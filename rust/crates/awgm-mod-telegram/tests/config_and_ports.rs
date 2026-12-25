//! Тесты конфигурации, сценариев, сетевых профилей, RAM-бюджета, портов и `tproxy` (`B1`–`B10`, `B30`, `B53`–`B56`, `B80`, `B112`).

use awgm_mod_telegram::*;

fn synthetic_secret(byte: u8) -> MtProtoSecret {
    MtProtoSecret::from_bytes([byte; 16])
}

fn sample_endpoint(id: &str, host: &str) -> WebProxyEndpoint {
    WebProxyEndpoint {
        id: id.to_owned(),
        hostname: host.to_owned(),
        listen_port: 8084,
        admin_port: 8086,
        description: String::new(),
        preset: None,
        carrier_mode: None,
        is_cdn: false,
        enabled: true,
        external_backend: false,
        public_upstream: String::new(),
        base_path: String::new(),
    }
}

// B1, B2: сценарии работы (direct_fake_tls, cdn_http, dual) и enabled=false.
#[test]
fn b1_b2_scenarios_and_direct_fake_tls_skips_web() {
    let dummy = synthetic_secret(0x99);
    let mut cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::DirectFakeTls,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        ..TelegramConfig::default()
    };

    assert!(cfg.is_direct_enabled());
    assert!(!cfg.is_raw_enabled());
    assert!(!cfg.is_web_enabled());
    assert!(cfg.opens_direct_wan());
    assert!(desired_ingress_route_claims(&cfg).is_empty());

    let mtproto = render_mtproto_config(&cfg, &dummy, 1_700_000_000).expect("mtproto рендерится");
    assert!(mtproto.direct_enabled);
    assert_eq!(mtproto.direct_listen.as_deref(), Some("0.0.0.0:8443"));
    assert!(!mtproto.raw_enabled);
    assert!(mtproto.raw_listen.is_none());

    cfg.scenario = Scenario::CdnHttp;
    assert!(!cfg.is_direct_enabled());
    assert!(cfg.is_raw_enabled());
    assert!(cfg.is_web_enabled());
    assert!(!cfg.opens_direct_wan());

    cfg.scenario = Scenario::Dual;
    assert!(cfg.is_direct_enabled());
    assert!(cfg.is_raw_enabled());
    assert!(cfg.is_web_enabled());

    cfg.enabled = false;
    assert!(!cfg.is_direct_enabled());
    assert!(!cfg.is_raw_enabled());
    assert!(!cfg.is_web_enabled());
    assert!(!cfg.opens_direct_wan());
}

// B3, Q8: 4 поддерживаемых профиля, вывод по is_cdn + KeenDNS-зонам, отказ для cdn_file_https.
#[test]
fn b3_four_presets_and_inference_rejects_cdn_file_https() {
    let ck = resolve_preset_spec(NetworkPreset::CdnKeenDns);
    assert_eq!(ck.carrier_mode, CarrierMode::HttpsLanes);
    assert_eq!(ck.carrier_batch_bytes, 2 * 1024 * 1024);
    assert_eq!(ck.max_pending_per_session, 32 * 1024 * 1024);
    assert_eq!(ck.max_streams_per_session, 128);
    assert_eq!(ck.idle_timeout, "300s");
    assert_eq!(ck.reconnect_grace, "120s");
    assert_eq!(ck.long_poll_timeout, "25s");

    let cs = resolve_preset_spec(NetworkPreset::CdnStatic);
    assert_eq!(cs.carrier_mode, CarrierMode::HttpsLanes);
    assert_eq!(cs.carrier_batch_bytes, 512 * 1024);
    assert_eq!(cs.max_pending_per_session, 64 * 1024 * 1024);
    assert_eq!(cs.max_streams_per_session, 256);
    assert_eq!(cs.long_poll_timeout, "20s");

    let kd = resolve_preset_spec(NetworkPreset::KeenDns);
    assert_eq!(kd.carrier_mode, CarrierMode::WebSocketLanes);
    assert_eq!(kd.carrier_batch_bytes, 256 * 1024);
    assert_eq!(kd.idle_timeout, "180s");

    let si = resolve_preset_spec(NetworkPreset::StaticIp);
    assert_eq!(si.carrier_mode, CarrierMode::WebSocketLanes);
    assert_eq!(si.carrier_batch_bytes, 2 * 1024 * 1024);
    assert_eq!(si.reconnect_grace, "90s");

    // Q8: неподдерживаемый профиль cdn_file_https отклоняется.
    assert!(matches!(
        NetworkPreset::parse("cdn_file_https"),
        Err(ConfigError::UnsupportedPreset { .. })
    ));

    // Вывод профиля из is_cdn и облачной зоны KeenDNS.
    let cfg = TelegramConfig::default();
    let mut ep = sample_endpoint("ep-1", "home.keenetic.pro");
    ep.is_cdn = true;
    assert_eq!(infer_endpoint_preset(&ep, &cfg), NetworkPreset::CdnKeenDns);
    ep.is_cdn = false;
    assert_eq!(infer_endpoint_preset(&ep, &cfg), NetworkPreset::KeenDns);

    ep.hostname = "proxy.example.com".to_owned();
    ep.is_cdn = true;
    assert_eq!(infer_endpoint_preset(&ep, &cfg), NetworkPreset::CdnStatic);
    ep.is_cdn = false;
    assert_eq!(infer_endpoint_preset(&ep, &cfg), NetworkPreset::StaticIp);

    // #1443: единое правило зон KeenDNS `(?:keenetic|netcraze|crazedns)\.[a-z]+`,
    // включая новые TLD, схемы/порты и списки через запятую.
    for yes in [
        "home.keenetic.pro",
        "box.keenetic.io",
        "gw.netcraze.link",
        "edge.crazedns.ru",
        "https://my.keenetic.name:8443/path",
        "example.com, node.netcraze.club",
    ] {
        assert!(is_keendns_cloud_hostname(yes), "ожидался KeenDNS: {yes}");
    }
    for no in ["", "keenetic.pro", "example.com", "mykeenetic.pro", "127.0.0.1"] {
        assert!(!is_keendns_cloud_hostname(no), "не KeenDNS: {no}");
    }

    // Очистка networkPreset пустой строкой в ConfigPatch.
    let preset_cfg = TelegramConfig {
        network_preset: Some(NetworkPreset::KeenDns),
        ..TelegramConfig::default()
    };
    let clear_patch = ConfigPatch::from_strict_json(r#"{"networkPreset":""}"#).unwrap();
    let cleared = apply_config_patch(&preset_cfg, clear_patch, &PortPolicy::default(), 1_700_000_000)
        .unwrap();
    assert_eq!(cleared.network_preset, None);
    let keep_patch = ConfigPatch::from_strict_json(r#"{}"#).unwrap();
    let kept = apply_config_patch(&preset_cfg, keep_patch, &PortPolicy::default(), 1_700_000_000)
        .unwrap();
    assert_eq!(kept.network_preset, Some(NetworkPreset::KeenDns));
}

// B4: ограничение лимитов веб-прокси при ОЗУ <= 350 МБ и прохождение валидации tproxy.
#[test]
fn b4_ram_constraints_apply_at_or_below_350mb_and_pass_tproxy_validation() {
    let mut ep = sample_endpoint("ep-1", "edge.example.com");
    ep.preset = Some(NetworkPreset::CdnKeenDns);
    ep.is_cdn = true;

    let low_ram_json =
        render_endpoint_tproxy_config_json(&ep, "profiles.json", "token.key", 256)
            .expect("генерация конфига")
            .expect("управляемый эндпоинт");
    let validated_low =
        validate_tproxy_config_json(&low_ram_json, None).expect("конфиг <=350МБ должен быть валиден");
    assert_eq!(validated_low.limits.carrier_batch_bytes, 512 * 1024);
    assert_eq!(validated_low.limits.max_pending_per_session, 4 * 1024 * 1024);
    assert_eq!(validated_low.limits.max_streams_per_session, 64);
    assert_eq!(validated_low.limits.max_pending_global, 16 * 1024 * 1024);
    assert_eq!(validated_low.limits.max_sessions_global, 16);

    let high_ram_json =
        render_endpoint_tproxy_config_json(&ep, "profiles.json", "token.key", 512)
            .expect("генерация конфига")
            .expect("управляемый эндпоинт");
    let validated_high =
        validate_tproxy_config_json(&high_ram_json, None).expect("конфиг >350МБ должен быть валиден");
    assert_eq!(validated_high.limits.carrier_batch_bytes, 2 * 1024 * 1024);
    assert_eq!(validated_high.limits.max_pending_per_session, 32 * 1024 * 1024);
    assert_eq!(validated_high.limits.max_streams_per_session, 128);
}

// B5, B6, B7: диапазон прямого порта, политика резервов, переходы и сохранённый невалидный порт.
#[test]
fn b5_b6_b7_direct_port_validation_and_transitions() {
    let policy = PortPolicy::go_reference_reserved();

    assert!(validate_direct_port(8443, &policy).is_ok());
    assert!(matches!(
        validate_direct_port(443, &policy),
        Err(PortError::OutOfRange { port: 443 })
    ));
    assert!(matches!(
        validate_direct_port(8085, &policy),
        Err(PortError::Reserved { port: 8085, .. })
    ));
    assert!(matches!(
        validate_direct_port(2222, &policy),
        Err(PortError::Reserved { port: 2222, .. })
    ));

    // B6: старт с сохранённым невалидным портом в прямом режиме отказывает с подсказкой.
    let stored_bad = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        direct_port: 443,
        direct_host: "203.0.113.10".to_owned(),
        ..TelegramConfig::default()
    };
    let mut start_next = stored_bad.clone();
    start_next.enabled = true;
    let err = validate_direct_port_transition(&stored_bad, &start_next, &policy)
        .expect_err("запуск с невалидным портом должен отклоняться");
    assert!(matches!(err, PortError::StoredInvalidDirectPort { .. }));
    assert!(err.to_string().contains("Смените прямой порт MTProto"));

    // B6: первое добавление direct_host на работающем сервисе с невалидным портом отклоняется.
    let running_no_host = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_port: 443,
        direct_host: String::new(),
        ..TelegramConfig::default()
    };
    let mut with_host = running_no_host.clone();
    with_host.direct_host = "203.0.113.10".to_owned();
    assert!(validate_direct_port_transition(&running_no_host, &with_host, &policy).is_err());

    // B7: сохранённый невалидный порт не блокирует остановку и работу в cdn_http.
    let mut stopped = running_no_host.clone();
    stopped.enabled = false;
    assert!(validate_direct_port_transition(&running_no_host, &stopped, &policy).is_ok());

    let mut cdn_only = stored_bad.clone();
    cdn_only.enabled = true;
    cdn_only.scenario = Scenario::CdnHttp;
    assert!(validate_direct_port_transition(&stored_bad, &cdn_only, &policy).is_ok());
}

// B8: TestValidatePortsAndUpstreams_RejectsCollisionsAndSelfLoops.
#[test]
fn b8_validate_ports_and_upstreams_rejects_collisions_and_self_loops() {
    let mut cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        listen_port: 8085,
        direct_port: 8443,
        endpoints: vec![sample_endpoint("ep-1", "proxy.example.com")],
        ..TelegramConfig::default()
    };
    assert!(validate_ports_and_upstreams(&cfg).is_ok());

    // Конфликт direct_port и listen_port.
    cfg.direct_port = 8085;
    assert!(matches!(
        validate_ports_and_upstreams(&cfg),
        Err(PortError::Conflict { port: 8085, .. })
    ));

    // Конфликт direct_port с raw 2398.
    cfg.direct_port = DEFAULT_RAW_PORT;
    assert!(matches!(
        validate_ports_and_upstreams(&cfg),
        Err(PortError::Conflict { port: 2398, .. })
    ));

    // Петля cover_upstream на порт мультиплексора 8085.
    cfg.direct_port = 8443;
    cfg.cover_upstream = "http://127.0.0.1:8085".to_owned();
    assert!(matches!(
        validate_ports_and_upstreams(&cfg),
        Err(PortError::CoverUpstreamLoop { port: 8085, .. })
    ));

    // Некорректный cover_upstream (не loopback / с путём / https).
    for bad in [
        "https://127.0.0.1:3000",
        "http://localhost:3000",
        "http://192.0.2.1:3000",
        "http://127.0.0.1:3000/path",
        "http://user@127.0.0.1:3000",
    ] {
        cfg.cover_upstream = bad.to_owned();
        assert!(
            matches!(
                validate_ports_and_upstreams(&cfg),
                Err(PortError::InvalidCoverUpstream { .. })
            ),
            "ожидался отказ для {bad}"
        );
    }

    // Валидный голый loopback cover_upstream и "none".
    cfg.cover_upstream = "http://127.0.0.1:3000".to_owned();
    assert!(validate_ports_and_upstreams(&cfg).is_ok());
    cfg.cover_upstream = "none".to_owned();
    assert!(validate_ports_and_upstreams(&cfg).is_ok());

    // B80: external_backend ссылается сам на порт мультиплексора → ошибка.
    cfg.cover_upstream.clear();
    cfg.endpoints[0].external_backend = true;
    cfg.endpoints[0].listen_port = 8085;
    assert!(matches!(
        validate_ports_and_upstreams(&cfg),
        Err(PortError::ExternalBackendSelfLoop { port: 8085, .. })
    ));

    // B80: external_backend на стороннем порту не создаёт tproxy-конфиг и не конфликтует по admin_port.
    cfg.endpoints[0].listen_port = 9100;
    assert!(validate_ports_and_upstreams(&cfg).is_ok());
    assert!(
        render_endpoint_tproxy_config_json(&cfg.endpoints[0], "p.json", "t.key", 256)
            .expect("валидно")
            .is_none()
    );
}

// B9: TestTgWebProxy_UpdateConfig_EmptyDirectHostClears.
#[test]
fn b9_empty_direct_host_clears_and_absent_preserves() {
    let policy = PortPolicy::default();
    let initial = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_host: "home.example.com".to_owned(),
        direct_port: 8443,
        ..TelegramConfig::default()
    };
    assert!(initial.opens_direct_wan());

    // Отсутствующее поле directHost в JSON сохраняет прежний адрес.
    let patch_keep = ConfigPatch::from_strict_json(r#"{"tlsDomain":"example.org"}"#).unwrap();
    let kept = apply_config_patch(&initial, patch_keep, &policy, 1_700_000_000).unwrap();
    assert_eq!(kept.direct_host, "home.example.com");
    assert!(kept.opens_direct_wan());

    // Явная пустая строка "" очищает directHost и снимает необходимость WAN-файрвола.
    let patch_clear = ConfigPatch::from_strict_json(r#"{"directHost":""}"#).unwrap();
    let cleared = apply_config_patch(&kept, patch_clear, &policy, 1_700_000_000).unwrap();
    assert!(cleared.direct_host.is_empty());
    assert!(!cleared.opens_direct_wan());
}

// B10: TestGetInternalConfig_ReturnsCopy — изменение копии не влияет на исходный конфиг.
#[test]
fn b10_snapshot_copy_is_isolated() {
    let original = TelegramConfig {
        endpoints: vec![sample_endpoint("ep-1", "a.example.com")],
        ..TelegramConfig::default()
    };
    let mut copy = original.snapshot_copy();
    copy.endpoints[0].hostname = "mutated.example.com".to_owned();
    assert_eq!(original.endpoints[0].hostname, "a.example.com");
}

// B30: TestGenerateProfiles_DisabledUsersGetRandomDummy.
#[test]
fn b30_disabled_users_and_empty_users_use_dummy_secret() {
    let user_sec = synthetic_secret(0xaa);
    let dummy_sec = synthetic_secret(0x55);
    let ep = sample_endpoint("ep-1", "proxy.example.com");

    let cfg = TelegramConfig {
        users: vec![TelegramUser {
            id: "u-1".to_owned(),
            remark: "Выключенный".to_owned(),
            secret: user_sec.clone(),
            enabled: false,
            created_at: String::new(),
        }],
        ..TelegramConfig::default()
    };

    let doc = render_endpoint_profiles(&ep, &cfg, &dummy_sec, 1_700_000_000).unwrap();
    assert_eq!(doc.profiles.len(), 1);
    assert_eq!(doc.profiles[0].name, "default");
    assert_eq!(doc.profiles[0].secret, dummy_sec);
    assert_ne!(doc.profiles[0].secret, user_sec);

    // Нулевой секрет-заглушка и совпадение с секретом выключенного пользователя отклоняются.
    assert!(matches!(
        render_endpoint_profiles(&ep, &cfg, &synthetic_secret(0x00), 1_700_000_000),
        Err(ConfigError::Secret(SecretError::ZeroDummySecret))
    ));
    assert!(matches!(
        render_endpoint_profiles(&ep, &cfg, &user_sec, 1_700_000_000),
        Err(ConfigError::Secret(SecretError::DummyCollidesWithUser))
    ));

    // B19/B30: при пустом users и заданном корневом cfg.secret используется cfg.secret
    // (например, после POST /reset), а при отсутствии и users, и cfg.secret — dummy_sec.
    let root_sec = synthetic_secret(0x77);
    let secret_only = TelegramConfig {
        secret: Some(root_sec.clone()),
        users: Vec::new(),
        ..TelegramConfig::default()
    };
    assert_eq!(secret_only.active_secrets(1_700_000_000), vec![root_sec.clone()]);
    let doc_root = render_endpoint_profiles(&ep, &secret_only, &dummy_sec, 1_700_000_000).unwrap();
    assert_eq!(doc_root.profiles.len(), 1);
    assert_eq!(doc_root.profiles[0].secret, root_sec);

    let empty_both = TelegramConfig::default();
    assert!(empty_both.active_secrets(1_700_000_000).is_empty());
    let doc_empty = render_endpoint_profiles(&ep, &empty_both, &dummy_sec, 1_700_000_000).unwrap();
    assert_eq!(doc_empty.profiles[0].secret, dummy_sec);
}

// B8: проверка конфликтов портов использует настроенный cfg.backend, а не константу 2398.
#[test]
fn b8_configured_backend_port_collisions_are_rejected() {
    let mut direct_vs_backend = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_port: 9443,
        backend: "127.0.0.1:9443".to_owned(),
        ..TelegramConfig::default()
    };
    assert!(matches!(
        validate_ports_and_upstreams(&direct_vs_backend),
        Err(PortError::Conflict { port: 9443, .. })
    ));

    direct_vs_backend.direct_port = 9444;
    direct_vs_backend.listen_port = 9443;
    assert!(matches!(
        validate_ports_and_upstreams(&direct_vs_backend),
        Err(PortError::Conflict { port: 9443, .. })
    ));

    direct_vs_backend.listen_port = 8085;
    direct_vs_backend.endpoints = vec![WebProxyEndpoint {
        listen_port: 9443,
        admin_port: 18086,
        ..sample_endpoint("ep-1", "proxy.example.com")
    }];
    assert!(matches!(
        validate_ports_and_upstreams(&direct_vs_backend),
        Err(PortError::Conflict { port: 9443, .. })
    ));
}

// B53, B54, B55, B56, B112: строгий разбор tproxy config/profiles, hostname, base_path, public_source и лимиты.
#[test]
fn b53_b54_b55_b56_tproxy_validation_rules() {
    // B53: Hostname validation (TestHostnameValidation).
    for valid in [
        "site.example",
        "xn--bcher-kva.example",
        "a.b.example",
        &format!("{}.example", "a".repeat(63)),
    ] {
        assert!(validate_tproxy_hostname(valid).is_ok(), "valid: {valid}");
    }
    for invalid in [
        "localhost",
        "127.0.0.1",
        "[::1]",
        "HTTPS://site.example",
        "Site.example",
        "bücher.example",
        "site.example.",
        "site.example:443",
        "site/example",
        "site\\example",
        "site..example",
        "-site.example",
        "site-.example",
        "site_example.com",
        &format!("{}.example", "a".repeat(64)),
        &format!("{}aa", "a.".repeat(127)),
    ] {
        assert!(validate_tproxy_hostname(invalid).is_err(), "invalid: {invalid}");
    }

    // B54: ValidateBasePath + wire_base (TestValidateBasePath, TestBaseIsAlwaysSlashDelimited).
    for valid in [
        "",
        "a",
        "dobry-cola-super-app",
        "MixedCase",
        "two/segments",
        "a/b/c9_x-y",
        &"a".repeat(MAX_BASE_PATH_LENGTH),
    ] {
        assert!(validate_base_path(valid).is_ok(), "valid base_path: {valid}");
    }
    for invalid in [
        "/leading",
        "trailing/",
        "empty//segment",
        "-lead",
        "_lead",
        "a/-lead",
        "dot.ted",
        "..",
        "with space",
        "per%20cent",
        "unicode-é",
        &"a".repeat(MAX_BASE_PATH_LENGTH + 1),
    ] {
        assert!(validate_base_path(invalid).is_err(), "invalid base_path: {invalid}");
    }
    assert_eq!(wire_base(""), "/");
    assert_eq!(wire_base("a/b"), "/a/b/");

    // B55: ровно один public source, loopback public_upstream, запрет самоссылки.
    let no_source = r#"{"public_hostname":"proxy.example.com","profiles_file":"profiles.json"}"#;
    assert!(validate_tproxy_config_json(no_source, None).is_err());

    let two_sources = r#"{"public_hostname":"proxy.example.com","public_dir":"/srv/site","public_upstream":"http://127.0.0.1:3000","profiles_file":"profiles.json"}"#;
    assert!(validate_tproxy_config_json(two_sources, Some(&|_| true)).is_err());

    let self_ref = r#"{"public_hostname":"proxy.example.com","listen":"127.0.0.1:8080","public_upstream":"http://127.0.0.1:8080","profiles_file":"profiles.json"}"#;
    assert!(validate_tproxy_config_json(self_ref, None).is_err());

    let ok_v6 = r#"{"public_hostname":"proxy.example.com","public_upstream":"http://[::1]:3000","profiles_file":"profiles.json"}"#;
    assert!(validate_tproxy_config_json(ok_v6, None).is_ok());

    // B56: TestCarrierBatchMustFitDesktopLoopbackCap (> 2 MiB отклонён, 2 MiB принят).
    let oversized_batch = r#"{"public_hostname":"proxy.example.com","public_fallback":"builtin","profiles_file":"profiles.json","limits":{"carrier_batch_bytes":3145728,"max_body_bytes":4194304}}"#;
    assert!(validate_tproxy_config_json(oversized_batch, None).is_err());
    let max_batch = r#"{"public_hostname":"proxy.example.com","public_fallback":"builtin","profiles_file":"profiles.json","limits":{"carrier_batch_bytes":2097152,"max_body_bytes":4194304}}"#;
    assert!(validate_tproxy_config_json(max_batch, None).is_ok());

    // B56: TestDefaultReconnectGraceIsShort.
    assert_eq!(TproxyTimeouts::default().reconnect_grace, "2m");

    // B56: TestProfileStreamDefaultsRespectProfileCeiling & TestProfileLimitsCannotExceedGlobalCeilings.
    let global = TproxyLimits::default();
    let resolved = ProfileLimits {
        max_streams: 32,
        ..ProfileLimits::default()
    }
    .with_defaults(&global);
    assert_eq!(resolved.max_streams_per_session, 32);
    assert_eq!(resolved.max_backend_dials_in_flight, 32);
    assert_eq!(resolved.max_sessions, global.max_sessions_global);

    assert!(
        ProfileLimits {
            max_streams: global.max_streams_global + 1,
            ..ProfileLimits::default()
        }
        .validate_against_global(&global)
        .is_err()
    );
    assert!(
        ProfileLimits {
            max_streams: 16,
            max_streams_per_session: 17,
            ..ProfileLimits::default()
        }
        .validate_against_global(&global)
        .is_err()
    );

    // B56: TestPlainSecretMayBeginWithEE и default carrier_mode=https.
    let profiles_json = r#"{"profiles":[{"name":"default","secret":"ee0102030405060708090a0b0c0d0e0f","backend":"127.0.0.1:2398"}]}"#;
    let parsed_profiles = validate_tproxy_profiles_json(profiles_json, &global).unwrap();
    assert_eq!(parsed_profiles.len(), 1);
    assert_eq!(parsed_profiles[0].carrier_mode, CarrierMode::Https);
    assert_eq!(parsed_profiles[0].secret_len_bytes, 16);

    // B112: неизвестное поле и хвостовые данные отклоняются.
    let unknown_field = r#"{"public_hostname":"proxy.example.com","public_fallback":"builtin","profiles_file":"p.json","extra":1}"#;
    assert!(matches!(
        validate_tproxy_config_json(unknown_field, None),
        Err(ConfigError::InvalidJson { .. })
    ));
    let trailing = r#"{"public_hostname":"proxy.example.com","public_fallback":"builtin","profiles_file":"p.json"} {"extra":true}"#;
    assert!(matches!(
        validate_tproxy_config_json(trailing, None),
        Err(ConfigError::InvalidJson { .. })
    ));

    // Версия схемы выше текущей отклоняется (`MODULES.md §5`).
    let newer_schema = r#"{"schema":99,"enabled":false}"#;
    assert!(matches!(
        TelegramConfig::from_strict_json(newer_schema),
        Err(ConfigError::UnsupportedSchema { found: 99, expected: 1 })
    ));
}

// B8, #1489: внешний бэкенд не может занимать ни один порт модуля, но несколько внешних
// эндпоинтов могут делить один внешний порт; отключённый встроенный первичный эндпоинт
// по-прежнему резервирует свои порты.
#[test]
fn b8_external_backend_conflicts_with_module_ports_and_primary_disabled_reserves() {
    // 1. Внешний бэкенд на порту direct_port или raw_port отклоняется с PortError::Conflict.
    let mut ext_hits_direct = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_port: 18443,
        listen_port: 18085,
        backend: "127.0.0.1:12398".to_owned(),
        ..TelegramConfig::default()
    };
    let mut ext = sample_endpoint("ep-ext", "ext.example.com");
    ext.external_backend = true;
    ext.listen_port = 18443;
    ext_hits_direct.endpoints = vec![ext.clone()];
    assert!(matches!(
        validate_ports_and_upstreams(&ext_hits_direct),
        Err(PortError::Conflict { port: 18443, .. })
    ));

    // 2. Внешний бэкенд на первом домене не может конфликтовать со вторым встроенным доменом.
    let mut ext_hits_embedded = ext_hits_direct.clone();
    ext_hits_embedded.endpoints[0].listen_port = 18090;
    let mut embedded = sample_endpoint("ep-2", "emb.example.com");
    embedded.listen_port = 18090;
    embedded.admin_port = 18092;
    ext_hits_embedded.endpoints.push(embedded);
    assert!(matches!(
        validate_ports_and_upstreams(&ext_hits_embedded),
        Err(PortError::Conflict { port: 18090, .. })
    ));

    // 3. Два внешних бэкенда могут делить один внешний порт (не совпадающий с портами модуля).
    let mut ext_shared = ext_hits_direct.clone();
    ext_shared.endpoints[0].listen_port = 19999;
    let mut ext2 = sample_endpoint("ep-ext2", "ext2.example.com");
    ext2.external_backend = true;
    ext2.listen_port = 19999;
    ext_shared.endpoints.push(ext2);
    assert!(validate_ports_and_upstreams(&ext_shared).is_ok());

    // 4. Отключённый встроенный первый эндпоинт по-прежнему резервирует свой порт.
    let mut primary_disabled = TelegramConfig {
        enabled: true,
        scenario: Scenario::CdnHttp,
        listen_port: 18085,
        backend: "127.0.0.1:12398".to_owned(),
        ..TelegramConfig::default()
    };
    let mut p0 = sample_endpoint("ep-1", "a.example.com");
    p0.enabled = false;
    p0.listen_port = 18084;
    p0.admin_port = 18086;
    let mut p1 = sample_endpoint("ep-2", "b.example.com");
    p1.listen_port = 18084;
    p1.admin_port = 18088;
    primary_disabled.endpoints = vec![p0, p1];
    assert!(matches!(
        validate_ports_and_upstreams(&primary_disabled),
        Err(PortError::Conflict { port: 18084, .. })
    ));
}

// B53, #1489: apply_config_patch отклоняет некорректные имена новых/изменённых включённых
// эндпоинтов даже при enabled=false или external_backend=true, сохраняя исключения для
// пустого первого домена, выключенных и уже сохранённых записей.
#[test]
fn b53_apply_config_patch_validates_new_endpoint_hostnames() {
    let policy = PortPolicy::default();
    let base = TelegramConfig::default();

    let mut bad_ext = sample_endpoint("ep-1", "https://bad.example.com/path");
    bad_ext.external_backend = true;
    let err = apply_config_patch(
        &base,
        ConfigPatch {
            enabled: Some(false),
            endpoints: Some(vec![bad_ext]),
            ..ConfigPatch::default()
        },
        &policy,
        1_700_000_000,
    )
    .expect_err("некорректный домен внешнего бэкенда должен отклоняться");
    assert!(matches!(err, ConfigError::Address(_)), "got {err:?}");

    // Пустой первый домен и выключенный второй эндпоинт допустимы.
    let p0 = sample_endpoint("ep-1", "");
    let mut p1 = sample_endpoint("ep-2", "not a host");
    p1.enabled = false;
    p1.listen_port = 18084;
    p1.admin_port = 18086;
    assert!(
        apply_config_patch(
            &base,
            ConfigPatch {
                enabled: Some(false),
                endpoints: Some(vec![p0, p1]),
                ..ConfigPatch::default()
            },
            &policy,
            1_700_000_000,
        )
        .is_ok()
    );

    // Уже сохранённый домен не блокирует правки других полей (включая public_hostname без endpoints).
    let legacy_saved = TelegramConfig {
        endpoints: vec![sample_endpoint("ep-1", "legacy_invalid")],
        ..TelegramConfig::default()
    };
    assert!(
        apply_config_patch(
            &legacy_saved,
            ConfigPatch {
                enabled: Some(false),
                endpoints: Some(vec![sample_endpoint("ep-1", "legacy_invalid")]),
                ..ConfigPatch::default()
            },
            &policy,
            1_700_000_000,
        )
        .is_ok()
    );

    let legacy_top = TelegramConfig {
        public_hostname: "legacy_top_only".to_owned(),
        ..TelegramConfig::default()
    };
    assert!(
        apply_config_patch(
            &legacy_top,
            ConfigPatch {
                enabled: Some(false),
                endpoints: Some(vec![sample_endpoint("ep-1", "legacy_top_only")]),
                ..ConfigPatch::default()
            },
            &policy,
            1_700_000_000,
        )
        .is_ok()
    );
}
