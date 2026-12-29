use serde_json::json;

use super::fixtures::{CONTAINER_I1, CONTAINER_I1_SPLIT, HPK, awg31};
use super::*;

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
    assert_eq!(body(&p), Some(want.clone()));

    // 3.0: флаги нулями, набор полей прежний (прошивка берёт его только целиком).
    want["random-trailers"] = json!(0);
    want["disable-cookies"] = json!(0);
    assert_eq!(body(&AwgParams { random_trailers: false, disable_cookies: false, ..p.clone() }), Some(want.clone()));

    // Незаданный параметр 3.x — ноль в обеих половинах.
    let only_rekey = AwgParams { header_protection_key: "".into(), content_padding_addition: "".into(), ..p.clone() };
    let v = body(&only_rekey).unwrap();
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
        body(&p20),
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
        body(&p10),
        Some(json!({"jc": 4, "jmin": 40, "jmax": 70, "s1": 0, "s2": 0, "h1": "5", "h2": "6", "h3": "7", "h4": "8"}))
    );
}

#[test]
fn tunnels_b11_asc_none_without_obfuscation() {
    assert_eq!(body(&AwgParams::default()), None);
    // qlen — не обфускация.
    assert_eq!(body(&AwgParams { qlen: 1000, ..AwgParams::default() }), None);
    assert!(body(&AwgParams { i1: "<b 0x01>".into(), ..AwgParams::default() }).is_some());
    assert!(body(&AwgParams { max_handshake_attempts: "5".into(), ..AwgParams::default() }).is_some());
    assert!(body(&AwgParams { random_trailers: true, ..AwgParams::default() }).is_some());
}

// Мутация: без check_tags / без верхней границы → красный. Случаи — Go `CheckTags`.
#[test]
fn tunnels_conf_signature_tags_checked() {
    let with = |i1: &str| check_awg(&AwgParams { jc: 3, i1: i1.into(), ..AwgParams::default() });
    for bad in ["<r>", "<r x>", "<r 100001>", "<b 0x0102><r -1>", "<R +5>", "<rc 5x>", "<rd>", "<r <b 0x01>"] {
        assert!(with(bad).is_err(), "{bad:?}");
    }
    for ok in ["<r 100000>", "<rc 0>", "<rd 5>", "<R  7 >", "<b 0x01><t><c>", "<rx 5>", "< r 5>", "<r5>", "<r 5"] {
        assert_eq!(with(ok), Ok(()), "{ok:?}");
    }
}

// Мутация: без проверки u16 → красный.
#[test]
fn tunnels_conf_junk_params_u16() {
    let with = |p: AwgParams| check_awg(&p);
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
    let with = |p: AwgParams| check_awg(&p);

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
}
