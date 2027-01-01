//! Адрес, настройки, маскировка и выгрузка `.conf`.

use super::*;

// B13, B14: IPv4 нормализация, сброс, отказ на IPv6 и занятый адрес —
// как в `/account/address`, так и при создании туннеля (`reuseAccount=true` и `false`).
#[tokio::test]
async fn warp_b13_b14_set_address_validation_and_conflict() {
    let mut data = ModuleData {
        account: Some(sample_acct("a1", "t1", [17u8; 32])),
        ..ModuleData::default()
    };
    let used = vec!["172.16.0.5".to_owned()];

    let ok = warp::set_address(&mut data, &used, "172.16.0.6/32").unwrap();
    assert_eq!(ok.address_v4, "172.16.0.6");

    assert_eq!(
        warp::set_address(&mut data, &used, "172.16.0.5/32")
            .unwrap_err()
            .code(),
        "freevpn.address_in_use"
    );
    assert_eq!(
        warp::set_address(&mut data, &used, "2001:db8::1")
            .unwrap_err()
            .code(),
        "freevpn.invalid_input"
    );
    let reset = warp::set_address(&mut data, &used, "").unwrap();
    assert_eq!(reset.address_v4, "172.16.0.2");

    // Занятый addressV4 отклоняется и при создании туннеля (reuseAccount=true и false).
    let busy_req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: String::new(),
        mode: Some(TargetMode::Kernel),
        target_id: String::new(),
        name: "WARP".to_owned(),
        address_v4: "172.16.0.5/32".to_owned(),
        protocol: "awg".to_owned(),
        awg: None,
        reuse_account: true,
    };
    assert_eq!(
        warp::prepare_create_reuse_account(&data, &[], &used, &busy_req)
            .unwrap_err()
            .code(),
        "freevpn.address_in_use"
    );

    let dir = TmpDir::new("fv-addr-create-s");
    let (_p, store) = open_store(&dir, Some(&data));
    let zero_fetch = FakeFetch::new("fv-addr-create-f", |c| {
        panic!("сеть не должна вызываться при занятом addressV4: {c:?}")
    });
    let mut busy_new = busy_req;
    busy_new.reuse_account = false;
    assert_eq!(
        warp_http::prepare_create_new_account(
            zero_fetch.client(),
            &store,
            CreateNewParams {
                tunnels: &[],
                used_ipv4: &used,
                req: &busy_new,
                secret: [18u8; 32],
                now_unix: 1000,
                route: None,
            },
        )
        .await
        .unwrap_err()
        .code(),
        "freevpn.address_in_use"
    );
}

// B26: умолчание — `quic_initial`, и у нового файла данных, и у файла без поля; годны ещё `dns`,
// `dtls`, `none` и `custom`, прочие профили (`stun`, `sip`) отклоняются `400`.
#[test]
fn warp_item6_signature_profiles() {
    assert_eq!(AwgParams::default().signature_profile, "quic_initial");
    // Мусора — с запасом к 7 пакетам, с которых провайдер пропускает рукопожатие; не названное
    // в запросе берётся отсюда же, а не нулём.
    let junk = |a: &AwgParams| (a.jc, a.jmin, a.jmax);
    assert_eq!(junk(&AwgParams::default()), (10, 40, 70));
    let partial: AwgParams = serde_json::from_str(r#"{"jc":7}"#).unwrap();
    assert_eq!(partial.signature_profile, "quic_initial");
    assert_eq!(junk(&partial), (7, 40, 70));
    let empty: AwgParams = serde_json::from_str("{}").unwrap();
    assert_eq!(empty, AwgParams::default());
    for profile in ["quic_initial", "dns", "dtls", "none", " QUIC_Initial "] {
        let awg = AwgParams {
            signature_profile: profile.to_owned(),
            ..AwgParams::default()
        };
        let ok = warp::validate_awg_params(awg).unwrap();
        assert_eq!(ok.signature_profile, profile.trim().to_lowercase());
    }
    for rejected in ["stun", "sip", "bogus"] {
        let awg = AwgParams {
            signature_profile: rejected.to_owned(),
            ..AwgParams::default()
        };
        let err = warp::validate_awg_params(awg).unwrap_err();
        assert_eq!(err.code(), "freevpn.invalid_input", "{rejected}");
    }

    let custom = AwgParams {
        signature_profile: "custom".to_owned(),
        i1: "<b 0xdeadbeef><r 8><rc 4><rd 4><t><c>".to_owned(),
        ..AwgParams::default()
    };
    let ok = warp::validate_awg_params(custom).unwrap();
    assert_eq!(ok.signature_profile, "custom");
    assert_eq!(ok.i1, "<b 0xdeadbeef><r 8><rc 4><rd 4><t><c>");

    for bad_i1 in ["<r -1>", "<x 4>", "<b 0xzz>", "<r 2000>", "plain text"] {
        let bad = AwgParams {
            signature_profile: "custom".to_owned(),
            i1: bad_i1.to_owned(),
            ..AwgParams::default()
        };
        assert_eq!(
            warp::validate_awg_params(bad).unwrap_err().code(),
            "freevpn.invalid_input",
            "{bad_i1}"
        );
    }
}

// B37: частичное обновление `POST /config` не затирает неуказанные поля.
#[test]
fn warp_item4_partial_config_patch() {
    let mut data = ModuleData::default();
    let route = FetchRoute::new("wg0", &["1.1.1.1".to_owned()]).unwrap();

    let c1 = warp::apply_config_patch(
        &mut data,
        ConfigPatch {
            warp_api_route: Some(Some(route.clone())),
            proton_api_route: Some(Some(route.clone())),
            scan_interface: Some("opkgtun3".to_owned()),
            exclude_colos: None,
            awg: None,
        },
    )
    .unwrap();
    assert_eq!(c1.scan_interface, "opkgtun3");
    assert_eq!(c1.warp_api_route, Some(route.clone()));
    assert_eq!(c1.awg.jc, 10);

    let c2 = warp::apply_config_patch(
        &mut data,
        ConfigPatch {
            warp_api_route: None,
            proton_api_route: None,
            scan_interface: None,
            exclude_colos: None,
            awg: Some(AwgParamsPatch {
                signature_profile: Some("custom".to_owned()),
                jc: Some(7),
                i1: Some("<b 0x0102>".to_owned()),
                ..AwgParamsPatch::default()
            }),
        },
    )
    .unwrap();
    assert_eq!(c2.scan_interface, "opkgtun3");
    assert_eq!((c2.warp_api_route, c2.proton_api_route), (Some(route.clone()), Some(route.clone())));
    assert_eq!(c2.awg.jc, 7);
    assert_eq!(c2.awg.jmin, 40);
    assert_eq!(c2.awg.i1, "<b 0x0102>");

    let clear_patch: ConfigPatch = serde_json::from_str(r#"{"warpApiRoute":null}"#).unwrap();
    let c3 = warp::apply_config_patch(&mut data, clear_patch).unwrap();
    assert!(c3.warp_api_route.is_none());
    assert_eq!(c3.proton_api_route, Some(route));
    assert_eq!(c3.awg.jc, 7);
    assert_eq!(c3.awg.i1, "<b 0x0102>");
}

// B26: сигнатура прежнего профиля в новый не переезжает; присланная вместе с профилем остаётся.
#[test]
fn warp_config_profile_change_drops_old_signature() {
    let mut data = ModuleData::default();
    let mut patch = |awg: AwgParamsPatch| {
        let patch = ConfigPatch {
            awg: Some(awg),
            ..ConfigPatch::default()
        };
        warp::apply_config_patch(&mut data, patch).unwrap().awg
    };
    let own = AwgParamsPatch {
        signature_profile: Some("custom".to_owned()),
        i1: Some("<b 0x0102>".to_owned()),
        i2: Some("<r 5>".to_owned()),
        ..AwgParamsPatch::default()
    };
    assert_eq!(patch(own).i1, "<b 0x0102>");
    let profile = |p: &str| AwgParamsPatch {
        signature_profile: Some(p.to_owned()),
        ..AwgParamsPatch::default()
    };
    let dns = patch(profile("dns"));
    assert_eq!((dns.i1.as_str(), dns.i2.as_str()), ("", ""));
    let ready = AwgParamsPatch {
        i1: Some("<b 0x0304>".to_owned()),
        ..profile("dtls")
    };
    assert_eq!(patch(ready).i1, "<b 0x0304>");
    assert_eq!(patch(profile("dtls")).i1, "<b 0x0304>", "тот же профиль сигнатуру не трогает");
}

// B27, B39, B45: сборка .conf, derive_warp_tunnel_name и отсутствие секретов в Debug.
#[test]
fn warp_b27_b39_b45_conf_export_and_secret_redaction() {
    let acct = sample_acct("exp-1", "SECRET-TOK-99", [18u8; 32]);
    let dbg_acct = format!("{acct:?}");
    assert!(!dbg_acct.contains("SECRET-TOK-99"));
    assert!(!dbg_acct.contains(&acct.private_key));
    let data = ModuleData {
        account: Some(acct.clone()),
        ..ModuleData::default()
    };

    let conf = warp::build_conf_with_options(
        &acct,
        &AwgParams {
            timing_jitter: true,
            content_padding: "10-100".to_owned(),
            disable_cookies: true,
            ..AwgParams::default()
        },
        Protocol::Awg,
        "162.159.192.1:2408",
        ConfOptions::default(),
    );
    assert!(conf.contains("ContentPaddingAddition = 10-100"));
    assert!(conf.contains("DisableCookies = on"));
    assert!(conf.contains("PersistentKeepalive = 25-35"));
    assert!(!conf.contains("I1 ="));

    assert_eq!(
        warp::derive_warp_tunnel_name("WARP", "hel"),
        Some("WARP HEL".to_owned())
    );
    assert_eq!(
        warp::derive_warp_tunnel_name("WARP FRA 2", "tll"),
        Some("WARP TLL 2".to_owned())
    );
    assert_eq!(warp::derive_warp_tunnel_name("WARP Mom", "HEL"), None);

    let exp = warp::export_conf(
        &data,
        &ExportRequest {
            endpoint: "162.159.192.1:2408".to_owned(),
            colo: "HEL".to_owned(),
            protocol: "wg".to_owned(),
            mtu: 1280,
            awg: None,
        },
    )
    .unwrap();
    assert_eq!(exp.filename, "warp-hel.conf");
    assert!(exp.content.contains(&acct.private_key));
    assert!(!exp.content.contains("Jc ="));
    assert!(!format!("{exp:?}").contains(&acct.private_key));
}

// B37: частичное обновление `config.scanInterface` сохраняется и сбрасывается пустой строкой.
#[test]
fn warp_item4_config_patch_preserves_scan_interface() {
    let mut data = ModuleData::default();
    let p1: ConfigPatch = serde_json::from_str(r#"{"scanInterface":"opkgtun3"}"#).unwrap();
    let c1 = warp::apply_config_patch(&mut data, p1).unwrap();
    assert_eq!(c1.scan_interface, "opkgtun3");

    // Правка другого поля не сбрасывает scanInterface.
    let p2: ConfigPatch = serde_json::from_str(r#"{"excludeColos":["KJA"]}"#).unwrap();
    let c2 = warp::apply_config_patch(&mut data, p2).unwrap();
    assert_eq!(c2.exclude_colos, ["KJA"]);
    assert_eq!(c2.scan_interface, "opkgtun3");

    // Пустая строка сбрасывает на маршрут по умолчанию.
    let p3: ConfigPatch = serde_json::from_str(r#"{"scanInterface":""}"#).unwrap();
    let c3 = warp::apply_config_patch(&mut data, p3).unwrap();
    assert!(c3.scan_interface.is_empty());
}
