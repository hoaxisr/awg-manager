use super::*;
use crate::data::CoreData;
use crate::ndms::Firmware;
use crate::tunnel::record::{AwgParams, TunnelCreate, TunnelId};
use awgm_proto::asc::body;
use awgm_proto::asc::fixtures::{CONTAINER_I1, CONTAINER_I1_SPLIT, HPK, awg31};
use serde_json::{Value, json};

const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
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

// Мутация: `None` прошивки пропускается / сравнение без сборки → красный.
#[test]
fn tunnels_q6_nativewg_refused_below_502a11_or_unknown() {
    let nwg = tunnel(|c| c.backend = Backend::NativeWg);
    for r in [None, Some(release(2, 'A', 10)), Some(release(1, 'C', 3)), Some(release(0, 'C', 9))] {
        let e = check(&nwg, r.as_ref()).unwrap_err();
        assert!(e.contains("5.02.A.11"), "{r:?}: {e}");
    }
    // Из резервной копии сохраняется и там, где не запустится (backup B15).
    assert_eq!(check_values(&nwg), Ok(()));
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

// Мутация: прежняя классификация Go (без всех четырёх H — WireGuard) → красный.
#[test]
fn tunnels_conf_junk_only_is_obfuscation_with_default_h() {
    let p = AwgParams { jc: 4, jmin: 40, jmax: 70, s1: 15, s2: 20, ..AwgParams::default() };
    let s = setconf(&tunnel(|c| c.interface.awg = p.clone()), None);
    assert!(s.contains("Jc = 4\nJmin = 40\nJmax = 70\nS1 = 15\nS2 = 20\nH1 = 1\nH2 = 2\nH3 = 3\nH4 = 4\n"), "{s}");
    assert!(!s.contains("S3"), "{s}");
    assert_eq!(
        body(&p),
        Some(json!({"jc": 4, "jmin": 40, "jmax": 70, "s1": 15, "s2": 20, "h1": "1", "h2": "2", "h3": "3", "h4": "4"}))
    );
    // Один H — тоже обфускация; пустые в ASC — дефолтами, не "".
    let v = body(&AwgParams { h2: "7".into(), ..AwgParams::default() }).unwrap();
    assert_eq!((v["h1"].clone(), v["h2"].clone(), v["h4"].clone()), (json!("1"), json!("7"), json!("4")));
    // I без H: расширенный набор с дефолтными H.
    let v = body(&AwgParams { i1: "<b 0x01>".into(), ..AwgParams::default() }).unwrap();
    assert_eq!((v["h3"].clone(), v["i1"].clone()), (json!("3"), json!("<b 0x01>")));
    // S3 без I — расширенный набор, иначе ASC S3 не донёс бы.
    assert_eq!(body(&AwgParams { s3: 12, ..AwgParams::default() }).unwrap()["s3"], json!(12));
}

// Случаи — Go `validate_keepalive_test.go`.
#[test]
fn tunnels_conf_keepalive_port_go_cases() {
    let r = release(2, 'C', 2);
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
