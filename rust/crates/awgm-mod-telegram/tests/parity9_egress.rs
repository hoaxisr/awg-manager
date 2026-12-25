//! Автономные детерминированные офлайн-тесты паритета Go/Rust для подсистемы
//! исходящих каналов (egress), валидации портов, WAN-файрвола, `procport` и событий ядра
//! (база `c8838f03`, без I/O, сокетов, подпроцессов, RNG и внешних ресурсов).

use std::collections::BTreeSet;

use awgm_mod_telegram::*;

const SYNTH_PASS_1: &str = "  synth-pw-01  ";
const SYNTH_PASS_2: &str = "synth-pw-02";
const SYNTH_PASS_3: &str = "synth-new-pw-03";
const NOW_UNIX: i64 = 1_795_000_000;

fn synth_device_check(dev: &str) -> Result<(), String> {
    match dev {
        "nwg_ok" | "opkgtun3" => Ok(()),
        other => Err(format!("interface down: {other}")),
    }
}

fn direct_spec(id: &str, device: &str, weight: u32, enabled: bool) -> UpstreamSpec {
    UpstreamSpec {
        id: id.to_owned(),
        kind: UpstreamKind::Direct,
        device: device.to_owned(),
        address: String::new(),
        username: String::new(),
        password: None,
        weight,
        enabled,
    }
}

fn socks5_spec(
    id: &str,
    address: &str,
    username: &str,
    password: Option<&str>,
    weight: u32,
    enabled: bool,
) -> UpstreamSpec {
    UpstreamSpec {
        id: id.to_owned(),
        kind: UpstreamKind::Socks5,
        device: String::new(),
        address: address.to_owned(),
        username: username.to_owned(),
        password: password.map(SecretString::new),
        weight,
        enabled,
    }
}

fn ep_spec(
    id: &str,
    hostname: &str,
    listen_port: u16,
    admin_port: u16,
    external_backend: bool,
    enabled: bool,
) -> WebProxyEndpoint {
    WebProxyEndpoint {
        id: id.to_owned(),
        hostname: hostname.to_owned(),
        listen_port,
        admin_port,
        description: String::new(),
        preset: None,
        carrier_mode: None,
        is_cdn: false,
        enabled,
        external_backend,
        public_upstream: String::new(),
        base_path: String::new(),
    }
}

// Case 01 (paired with Go TestP9Egress_01_NormalizeAndEffectiveUpstreams):
// нормализация upstreams, эффективный/активный список, первичный интерфейс и публичное представление.
#[test]
fn p9egress_01_normalize_and_effective_upstreams() {
    let raw = vec![
        direct_spec("", " direct ", 0, true),
        socks5_spec(
            " s5-main ",
            " 10.0.0.2:1080 ",
            " alice ",
            Some(SYNTH_PASS_1),
            7,
            true,
        ),
        direct_spec("", " nwg2 ", 3, false),
    ];

    let norm = normalize_upstreams(&raw);
    assert_eq!(norm.len(), 3);
    assert_eq!(norm[0].id, "up-1");
    assert_eq!(norm[0].kind, UpstreamKind::Direct);
    assert_eq!(norm[0].device, "");
    assert_eq!(norm[0].weight, 1);
    assert!(norm[0].enabled);

    assert_eq!(norm[1].id, "s5-main");
    assert_eq!(norm[1].kind, UpstreamKind::Socks5);
    assert_eq!(norm[1].address, "10.0.0.2:1080");
    assert_eq!(norm[1].username, "alice");
    assert_eq!(
        norm[1].password.as_ref().map(SecretString::expose),
        Some(SYNTH_PASS_1)
    );
    assert_eq!(norm[1].weight, 7);
    assert!(norm[1].enabled);

    assert_eq!(norm[2].id, "up-3");
    assert_eq!(norm[2].device, "nwg2");
    assert_eq!(norm[2].weight, 3);
    assert!(!norm[2].enabled);

    let pub_views: Vec<PublicUpstreamSpec> = norm.iter().map(UpstreamSpec::to_public).collect();
    assert!(!pub_views[0].password_set);
    assert!(pub_views[1].password_set);
    assert!(!pub_views[2].password_set);
    assert_eq!(pub_views[1].id, "s5-main");
    assert_eq!(pub_views[1].address, "10.0.0.2:1080");
    assert_eq!(pub_views[1].username, "alice");
    assert_eq!(pub_views[1].weight, 7);

    let serialized = serde_json::to_string(&pub_views).unwrap();
    assert!(!serialized.contains(SYNTH_PASS_1));
    assert!(!serialized.contains("\"password\":"));

    let cfg = TelegramConfig {
        upstreams: raw,
        ..TelegramConfig::default()
    };
    let enabled = cfg.enabled_upstreams();
    assert_eq!(enabled.len(), 2);
    assert_eq!(enabled[0].id, "up-1");
    assert_eq!(enabled[1].id, "s5-main");
    assert_eq!(cfg.primary_upstream_device(), "direct");

    let cfg_fallback_direct = TelegramConfig {
        upstream_device: " direct ".to_owned(),
        ..TelegramConfig::default()
    };
    let eff_direct = cfg_fallback_direct.effective_upstreams();
    assert_eq!(eff_direct.len(), 1);
    assert_eq!(eff_direct[0].id, "up-1");
    assert_eq!(eff_direct[0].device, "");
    assert_eq!(eff_direct[0].weight, 1);
    assert!(eff_direct[0].enabled);
    assert_eq!(cfg_fallback_direct.primary_upstream_device(), "direct");

    let cfg_fallback_dev = TelegramConfig {
        upstream_device: " opkgtun3 ".to_owned(),
        ..TelegramConfig::default()
    };
    let eff_dev = cfg_fallback_dev.effective_upstreams();
    assert_eq!(eff_dev.len(), 1);
    assert_eq!(eff_dev[0].device, "opkgtun3");
    assert_eq!(cfg_fallback_dev.primary_upstream_device(), "opkgtun3");

    let cfg_socks_primary = TelegramConfig {
        upstreams: vec![socks5_spec("s5", "10.0.0.2:1080", "", None, 1, true)],
        ..TelegramConfig::default()
    };
    assert_eq!(cfg_socks_primary.primary_upstream_device(), "");
}

// Case 02 (paired with Go TestP9Egress_02_ValidateUpstreamsMatrix):
// матрица позитивной и негативной валидации исходящих каналов.
#[test]
fn p9egress_02_validate_upstreams_matrix() {
    assert!(validate_upstreams(&[]).is_ok());

    let valid = [
        direct_spec("d0", "", 0, true),
        direct_spec("d1", "direct", 1, true),
        direct_spec("d32", "a2345678901234567890123456789012", 65_535, true),
        socks5_spec("s4", "10.0.0.2:1080", "", None, 1, true),
        socks5_spec("s6", "[::1]:1080", "", None, 2, true),
        socks5_spec("sd", "proxy.example:65535", "", None, 3, false),
    ];
    assert!(validate_upstreams(&valid).is_ok());

    assert_eq!(
        validate_upstreams(&[direct_spec("w", "eth0", 65_536, true)]),
        Err(EgressError::InvalidWeight { index: 1 })
    );
    for bad_dev in [
        "a23456789012345678901234567890123",
        "eth 0",
        "eth\t0",
        "net/0",
        "eth\n0",
    ] {
        assert!(
            matches!(
                validate_upstreams(&[direct_spec("d", bad_dev, 1, true)]),
                Err(EgressError::InvalidDeviceName { .. })
            ),
            "bad device must fail: {bad_dev:?}"
        );
    }
    for bad_addr in [
        "10.0.0.2",
        ":1080",
        "10.0.0.2:0",
        "10.0.0.2:65536",
        "10.0.0.2:abc",
        "::1:1080",
        "host]:1080",
        "a[b]:1080",
    ] {
        assert_eq!(
            validate_upstreams(&[socks5_spec("s", bad_addr, "", None, 1, true)]),
            Err(EgressError::InvalidSocks5Address { index: 1 }),
            "bad socks5 address must fail: {bad_addr:?}"
        );
    }
    assert_eq!(
        validate_upstreams(&[direct_spec("off", "eth0", 1, false)]),
        Err(EgressError::NoEnabledUpstream)
    );
}

// Case 03 (paired with Go TestP9Egress_03_PreserveSocks5Passwords):
// сохранение пароля SOCKS5 строго при точном совпадении (id, socks5, address, username).
#[test]
fn p9egress_03_preserve_socks5_passwords() {
    let stored = [
        direct_spec("up-1", "nwg0", 5, true),
        socks5_spec(
            "up-socks",
            "10.0.0.2:1080",
            "tguser",
            Some(SYNTH_PASS_2),
            1,
            true,
        ),
    ];

    let same_target = vec![
        stored[0].clone(),
        socks5_spec("up-socks", "10.0.0.2:1080", "tguser", None, 9, true),
    ];
    let got_same = preserve_upstream_passwords(same_target, &stored);
    assert_eq!(
        got_same[1].password.as_ref().map(SecretString::expose),
        Some(SYNTH_PASS_2)
    );
    assert_eq!(got_same[1].weight, 9);

    let diff_addr = vec![socks5_spec(
        "up-socks",
        "198.51.100.9:1080",
        "tguser",
        None,
        1,
        true,
    )];
    assert!(preserve_upstream_passwords(diff_addr, &stored)[0].password.is_none());

    let diff_user = vec![socks5_spec(
        "up-socks",
        "10.0.0.2:1080",
        "other",
        None,
        1,
        true,
    )];
    assert!(preserve_upstream_passwords(diff_user, &stored)[0].password.is_none());

    let diff_id = vec![socks5_spec(
        "up-socks-2",
        "10.0.0.2:1080",
        "tguser",
        None,
        1,
        true,
    )];
    assert!(preserve_upstream_passwords(diff_id, &stored)[0].password.is_none());

    let diff_type = vec![direct_spec("up-socks", "nwg0", 1, true)];
    assert!(preserve_upstream_passwords(diff_type, &stored)[0].password.is_none());

    let explicit_new = vec![socks5_spec(
        "up-socks",
        "10.0.0.2:1080",
        "tguser",
        Some(SYNTH_PASS_3),
        1,
        true,
    )];
    assert_eq!(
        preserve_upstream_passwords(explicit_new, &stored)[0]
            .password
            .as_ref()
            .map(SecretString::expose),
        Some(SYNTH_PASS_3)
    );

    let empty_stored = vec![socks5_spec(
        "up-socks",
        "10.0.0.2:1080",
        "tguser",
        None,
        1,
        true,
    )];
    assert!(preserve_upstream_passwords(empty_stored, &[])[0].password.is_none());
}

// Case 04 (paired with Go TestP9Egress_04_EgressTransitionAndReachability):
// триггеры проверки egress при переходах и фильтрация выключенных записей в reachability.
#[test]
fn p9egress_04_egress_transition_and_reachability() {
    let base_up = [direct_spec("up-1", "direct", 0, true)];
    let norm_up = [direct_spec("up-1", "", 1, true)];
    let changed_dev = [direct_spec("up-1", "nwg_ok", 1, true)];

    assert!(should_validate_egress_on_transition(
        false, true, &base_up, &norm_up
    ));
    assert!(!should_validate_egress_on_transition(
        true, true, &base_up, &norm_up
    ));
    assert!(should_validate_egress_on_transition(
        true,
        true,
        &norm_up,
        &changed_dev
    ));
    assert!(!should_validate_egress_on_transition(
        true, false, &norm_up, &norm_up
    ));

    // Один нерабочий direct + один рабочий WAN -> OK.
    assert!(
        validate_enabled_upstreams_reachability(
            &[
                direct_spec("u-bad", "nwg_down", 5, true),
                direct_spec("u-wan", "", 1, true),
            ],
            synth_device_check,
        )
        .is_ok()
    );

    // Один нерабочий direct + один включённый SOCKS5 -> OK.
    assert!(
        validate_enabled_upstreams_reachability(
            &[
                direct_spec("u-bad", "nwg_down", 5, true),
                socks5_spec("u-s5", "10.0.0.2:1080", "", None, 1, true),
            ],
            synth_device_check,
        )
        .is_ok()
    );

    // Только нерабочий direct -> ошибка.
    assert!(matches!(
        validate_enabled_upstreams_reachability(
            &[direct_spec("u-bad", "nwg_down", 1, true)],
            synth_device_check,
        ),
        Err(EgressError::AllUpstreamsUnavailable { .. })
    ));

    // Выключенный direct WAN не должен маскировать нерабочий включённый канал.
    assert!(matches!(
        validate_enabled_upstreams_reachability(
            &[
                direct_spec("u-off", "", 1, false),
                direct_spec("u-bad", "nwg_down", 1, true),
            ],
            synth_device_check,
        ),
        Err(EgressError::AllUpstreamsUnavailable { .. })
    ));

    // Выключенный SOCKS5 не должен маскировать нерабочий включённый канал.
    assert!(matches!(
        validate_enabled_upstreams_reachability(
            &[
                socks5_spec("u-off", "10.0.0.2:1080", "", None, 1, false),
                direct_spec("u-bad", "nwg_down", 1, true),
            ],
            synth_device_check,
        ),
        Err(EgressError::AllUpstreamsUnavailable { .. })
    ));

    // Все каналы выключены -> NoEnabledUpstream.
    assert_eq!(
        validate_enabled_upstreams_reachability(
            &[direct_spec("u-off", "nwg_ok", 1, false)],
            synth_device_check,
        ),
        Err(EgressError::NoEnabledUpstream)
    );
}

// Case 05 (paired with Go TestP9Egress_05_DirectPortValidationAndTransitions):
// валидация прямого порта, политика резервов, OpensDirectWAN и правила переходов.
#[test]
fn p9egress_05_direct_port_validation_and_transitions() {
    let go_policy = PortPolicy::go_reference_reserved();
    for port in [
        0u16, 22, 80, 443, 1023, 1099, 2222, 2398, 3553, 8084, 8085, 8086, 9007, 9008, 9009,
        51820,
    ] {
        assert!(
            validate_direct_port(port, &go_policy).is_err(),
            "port {port} must be rejected"
        );
    }
    for port in [DIRECT_PORT_MIN, 2053, DEFAULT_DIRECT_PORT, 9443, DIRECT_PORT_MAX] {
        assert!(
            validate_direct_port(port, &go_policy).is_ok(),
            "port {port} must be accepted"
        );
    }

    // Модульная политика 3.0 резервирует собственные порты модуля и допускает расширение от ядра.
    let mod_policy = PortPolicy::module_internal().with_extra_reserved(2222, "ядро Web UI");
    assert!(matches!(
        validate_direct_port(8085, &mod_policy),
        Err(PortError::Reserved { port: 8085, .. })
    ));
    assert!(matches!(
        validate_direct_port(2222, &mod_policy),
        Err(PortError::Reserved { port: 2222, .. })
    ));

    assert!(
        !TelegramConfig {
            enabled: true,
            scenario: Scenario::Dual,
            direct_host: "   ".to_owned(),
            ..TelegramConfig::default()
        }
        .opens_direct_wan()
    );
    assert!(
        !TelegramConfig {
            enabled: true,
            scenario: Scenario::CdnHttp,
            direct_host: "203.0.113.10".to_owned(),
            ..TelegramConfig::default()
        }
        .opens_direct_wan()
    );
    assert!(
        !TelegramConfig {
            enabled: false,
            scenario: Scenario::Dual,
            direct_host: "203.0.113.10".to_owned(),
            ..TelegramConfig::default()
        }
        .opens_direct_wan()
    );
    assert!(
        TelegramConfig {
            enabled: true,
            scenario: Scenario::DirectFakeTls,
            direct_host: "203.0.113.10".to_owned(),
            ..TelegramConfig::default()
        }
        .opens_direct_wan()
    );
    assert_eq!(
        TelegramConfig {
            direct_port: 0,
            ..TelegramConfig::default()
        }
        .effective_direct_port(),
        DEFAULT_DIRECT_PORT
    );

    let off_host = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        ..TelegramConfig::default()
    };
    let on_host_8443 = TelegramConfig {
        enabled: true,
        ..off_host.clone()
    };
    let on_host_9443 = TelegramConfig {
        direct_port: 9443,
        ..on_host_8443.clone()
    };
    let on_no_host = TelegramConfig {
        direct_host: String::new(),
        ..on_host_8443.clone()
    };
    let on_cdn = TelegramConfig {
        scenario: Scenario::CdnHttp,
        ..on_host_8443.clone()
    };

    assert!(opens_direct_wan_anew(&off_host, &on_host_8443));
    assert!(opens_direct_wan_anew(&on_no_host, &on_host_8443));
    assert!(opens_direct_wan_anew(&on_host_8443, &on_host_9443));
    assert!(!opens_direct_wan_anew(&on_host_8443, &on_host_8443));
    assert!(!opens_direct_wan_anew(&on_host_8443, &on_cdn));
    assert!(!opens_direct_wan_anew(&on_host_8443, &off_host));
    assert!(!opens_direct_wan_anew(&on_host_8443, &on_no_host));

    for legacy_port in [443u16, 2222] {
        let stored_off = TelegramConfig {
            enabled: false,
            scenario: Scenario::Dual,
            direct_port: legacy_port,
            direct_host: "203.0.113.10".to_owned(),
            ..TelegramConfig::default()
        };
        let mut start_next = stored_off.clone();
        start_next.enabled = true;
        let err = validate_direct_port_transition(&stored_off, &start_next, &go_policy)
            .expect_err("запуск с невалидным портом обязан отклоняться");
        assert!(matches!(err, PortError::StoredInvalidDirectPort { .. }));
        assert!(err.to_string().contains("Смените прямой порт MTProto"));

        let cdn_running = TelegramConfig {
            enabled: true,
            scenario: Scenario::CdnHttp,
            direct_port: legacy_port,
            ..TelegramConfig::default()
        };
        let mut to_dual = cdn_running.clone();
        to_dual.scenario = Scenario::Dual;
        assert!(matches!(
            validate_direct_port_transition(&cdn_running, &to_dual, &go_policy),
            Err(PortError::StoredInvalidDirectPort { .. })
        ));

        let running_no_host = TelegramConfig {
            enabled: true,
            scenario: Scenario::Dual,
            direct_port: legacy_port,
            ..TelegramConfig::default()
        };
        let mut add_host = running_no_host.clone();
        add_host.direct_host = "203.0.113.10".to_owned();
        assert!(matches!(
            validate_direct_port_transition(&running_no_host, &add_host, &go_policy),
            Err(PortError::StoredInvalidDirectPort { .. })
        ));

        let mut stop_next = running_no_host.clone();
        stop_next.enabled = false;
        assert!(validate_direct_port_transition(&running_no_host, &stop_next, &go_policy).is_ok());

        let mut edit_tls = running_no_host.clone();
        edit_tls.tls_domain = "example.org".to_owned();
        assert!(validate_direct_port_transition(&running_no_host, &edit_tls, &go_policy).is_ok());

        let mut start_cdn = stored_off.clone();
        start_cdn.enabled = true;
        start_cdn.scenario = Scenario::CdnHttp;
        assert!(validate_direct_port_transition(&stored_off, &start_cdn, &go_policy).is_ok());

        let valid_off = TelegramConfig {
            enabled: false,
            scenario: Scenario::Dual,
            direct_port: 8443,
            ..TelegramConfig::default()
        };
        let mut bad_change = valid_off.clone();
        bad_change.direct_port = legacy_port;
        assert!(validate_direct_port_transition(&valid_off, &bad_change, &go_policy).is_err());

        let mut fix_port = stored_off.clone();
        fix_port.direct_port = 9443;
        assert!(validate_direct_port_transition(&stored_off, &fix_port, &go_policy).is_ok());
    }
}

// Case 06 (paired with Go TestP9Egress_06_PortsAndCoverUpstreamsCollisions):
// коллизии портов, неявный первичный эндпоинт (пустой endpoints + public_hostname) и петли cover_upstream.
#[test]
fn p9egress_06_ports_and_cover_upstreams_collisions() {
    assert!(
        validate_ports_and_upstreams(&TelegramConfig {
            enabled: false,
            scenario: Scenario::Dual,
            listen_port: 8443,
            direct_port: 8443,
            ..TelegramConfig::default()
        })
        .is_ok()
    );

    let base_implicit = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        listen_port: DEFAULT_LISTEN_PORT,
        admin_port: DEFAULT_ADMIN_PORT,
        direct_port: DEFAULT_DIRECT_PORT,
        public_hostname: "tg.example.com".to_owned(),
        ..TelegramConfig::default()
    };
    assert!(validate_ports_and_upstreams(&base_implicit).is_ok());

    for ok_cover in [
        "http://127.0.0.1:9008",
        "http://[::1]:9008",
        "none",
        "NONE",
    ] {
        let mut c = base_implicit.clone();
        c.cover_upstream = ok_cover.to_owned();
        assert!(
            validate_ports_and_upstreams(&c).is_ok(),
            "cover_upstream {ok_cover} must be accepted"
        );
    }

    // Неявный первичный эндпоинт (:8084 listen, :8086 admin) и mux (:8085).
    let mut loop_8084 = base_implicit.clone();
    loop_8084.cover_upstream = "http://127.0.0.1:8084".to_owned();
    assert!(matches!(
        validate_ports_and_upstreams(&loop_8084),
        Err(PortError::CoverUpstreamLoop { port: 8084, .. })
    ));

    let mut conf_8086 = base_implicit.clone();
    conf_8086.cover_upstream = "http://127.0.0.1:8086".to_owned();
    assert!(matches!(
        validate_ports_and_upstreams(&conf_8086),
        Err(PortError::CoverUpstreamConflict { port: 8086, .. })
    ));

    let mut loop_8085 = base_implicit.clone();
    loop_8085.cover_upstream = "http://127.0.0.1:8085".to_owned();
    assert!(matches!(
        validate_ports_and_upstreams(&loop_8085),
        Err(PortError::CoverUpstreamLoop { port: 8085, .. })
    ));

    for (port_field, bad_port) in [
        ("direct_8084", 8084u16),
        ("direct_8086", 8086),
        ("direct_2398", DEFAULT_RAW_PORT),
        ("direct_8085", 8085),
    ] {
        let mut c = base_implicit.clone();
        c.direct_port = bad_port;
        assert!(
            matches!(
                validate_ports_and_upstreams(&c),
                Err(PortError::Conflict { port, .. }) if port == bad_port
            ),
            "{port_field} must conflict"
        );
    }

    let mut mux_8084 = base_implicit.clone();
    mux_8084.listen_port = DEFAULT_ENDPOINT_LISTEN_PORT;
    assert!(matches!(
        validate_ports_and_upstreams(&mux_8084),
        Err(PortError::Conflict { port: 8084, .. })
    ));

    // В direct_fake_tls локальный raw (2398) и web mux (8085) выключены.
    assert!(
        validate_ports_and_upstreams(&TelegramConfig {
            enabled: true,
            scenario: Scenario::DirectFakeTls,
            direct_port: DEFAULT_RAW_PORT,
            listen_port: DEFAULT_LISTEN_PORT,
            ..TelegramConfig::default()
        })
        .is_ok()
    );
    assert!(
        validate_ports_and_upstreams(&TelegramConfig {
            enabled: true,
            scenario: Scenario::DirectFakeTls,
            direct_port: DEFAULT_LISTEN_PORT,
            listen_port: DEFAULT_LISTEN_PORT,
            ..TelegramConfig::default()
        })
        .is_ok()
    );

    // Явные эндпоинты: external_backend self-loop, допустимый external_backend, дубль и выключенный дубль.
    let ext_loop = TelegramConfig {
        enabled: true,
        scenario: Scenario::CdnHttp,
        listen_port: 8085,
        endpoints: vec![ep_spec("ext", "ext.example.com", 8085, 8086, true, true)],
        ..TelegramConfig::default()
    };
    assert!(matches!(
        validate_ports_and_upstreams(&ext_loop),
        Err(PortError::ExternalBackendSelfLoop { port: 8085, .. })
    ));

    let ext_ok = TelegramConfig {
        enabled: true,
        scenario: Scenario::CdnHttp,
        listen_port: 8085,
        endpoints: vec![
            ep_spec("ep-1", "a.example.com", 8084, 8086, false, true),
            ep_spec("ext", "b.example.com", 9100, 8086, true, true),
        ],
        ..TelegramConfig::default()
    };
    assert!(validate_ports_and_upstreams(&ext_ok).is_ok());

    let dup_managed = TelegramConfig {
        enabled: true,
        scenario: Scenario::CdnHttp,
        listen_port: 8085,
        endpoints: vec![
            ep_spec("ep-1", "a.example.com", 8084, 8086, false, true),
            ep_spec("ep-2", "b.example.com", 8084, 18086, false, true),
        ],
        ..TelegramConfig::default()
    };
    assert!(matches!(
        validate_ports_and_upstreams(&dup_managed),
        Err(PortError::Conflict { port: 8084, .. })
    ));

    let dup_disabled = TelegramConfig {
        enabled: true,
        scenario: Scenario::CdnHttp,
        listen_port: 8085,
        endpoints: vec![
            ep_spec("ep-1", "a.example.com", 8084, 8086, false, true),
            ep_spec("ep-2", "b.example.com", 8084, 8086, false, false),
        ],
        ..TelegramConfig::default()
    };
    assert!(validate_ports_and_upstreams(&dup_disabled).is_ok());

    for bad_cover in [
        "https://127.0.0.1:9008",
        "http://localhost:9008",
        "http://198.51.100.1:9008",
        "http://127.0.0.1:9008/sub",
        "http://127.0.0.1:9008?a=1",
        "http://127.0.0.1:9008#frag",
        "http://u:p@127.0.0.1:9008",
        "http://127.0.0.1:0",
    ] {
        let mut c = base_implicit.clone();
        c.cover_upstream = bad_cover.to_owned();
        assert!(
            matches!(
                validate_ports_and_upstreams(&c),
                Err(PortError::InvalidCoverUpstream { .. })
            ),
            "bad cover_upstream {bad_cover} must fail"
        );
    }
}

// Case 07 (paired with Go TestP9Egress_07_WanInterfaceFilterAndNdmInputParser):
// фильтрация WAN-интерфейсов и разбор `_NDM_INPUT`.
#[test]
fn p9egress_07_wan_interface_filter_and_ndm_input_parser() {
    for allowed in [
        "eth3", "ETH3", " eth2.4 ", "ppp0", "qmi_br0", "usb0", "apcli0", "bridge0", "br",
    ] {
        assert!(
            is_allowed_direct_wan_interface(allowed),
            "expected {allowed:?} to be allowed"
        );
    }
    for rejected in [
        "",
        "   ",
        "lo",
        "LO",
        "br0",
        "br1",
        "BR99",
        "opkgtun10",
        "t2s0",
        "tun0",
        "tap0",
        "wg0",
        "nwg2",
        "awg0",
        "sstp0",
        "ovpn0",
    ] {
        assert!(
            !is_allowed_direct_wan_interface(rejected),
            "expected {rejected:?} to be rejected"
        );
    }

    let ndm_input = "\
-N _NDM_INPUT
-A INPUT -i eth0 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i eth3 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT --in-interface qmi_br0 --jump _NDM_IP_PUBLIC
-A _NDM_INPUT -i ppp0 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC
-A _NDM_INPUT ! -i eth9 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i eth4 -j _NDM_IP_PRIVATE
-A _NDM_INPUT -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i lo -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i br0 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i br1 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i opkgtun10 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i t2s0 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i tun0 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i tap0 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i wg0 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i nwg2 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i awgm0 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i sstp0 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i ovpn0 -j _NDM_IP_PUBLIC
";
    assert_eq!(
        parse_public_wan_ifaces(ndm_input),
        ["eth3", "qmi_br0", "ppp0"]
    );
}

// Case 08 (paired with Go TestP9Egress_08_DirectChainAcceptsAndCleanupAndHook):
// проверка `_NDM_IP_PUBLIC`, no-such-chain, планирование удаления правил и генерация хука.
#[test]
fn p9egress_08_direct_chain_accepts_and_cleanup_and_hook() {
    let allowed: BTreeSet<String> = ["qmi_br0".to_owned(), "ppp0".to_owned()]
        .into_iter()
        .collect();

    let accept_true = [
        "-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i ppp0 -s 0.0.0.0/0 -p tcp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC --in-interface qmi_br0 --source 0.0.0.0/0.0.0.0 --protocol TCP --dport 8443 --jump ACCEPT",
    ];
    for rule in accept_true {
        assert!(
            direct_chain_accepts_tcp_port(rule, 8443, &allowed),
            "expected ACCEPT match for {rule}"
        );
    }

    let accept_false = [
        "-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 9443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -p tcp -m tcp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i br1 -p tcp -m tcp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i nwg0 -p tcp -m tcp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i opkgtun10 -p tcp -m tcp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i + -p tcp -m tcp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC ! -i qmi_br0 -p tcp -m tcp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i qmi_br0 ! -p tcp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i qmi_br0 -p udp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp ! --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i qmi_br0 -s 192.0.2.1/32 -p tcp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i qmi_br0 ! -s 0.0.0.0/0 -p tcp --dport 8443 -j ACCEPT",
        "-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp --dport 8443 -j DROP",
    ];
    for rule in accept_false {
        assert!(
            !direct_chain_accepts_tcp_port(rule, 8443, &allowed),
            "expected rejection for {rule}"
        );
    }
    assert!(!direct_chain_accepts_tcp_port(
        accept_true[0],
        8443,
        &BTreeSet::new()
    ));

    assert!(is_iptables_no_such_chain(
        "iptables: No chain/target/match by that name."
    ));
    assert!(is_iptables_no_such_chain("iptables v1.8.7: No such chain."));
    assert!(!is_iptables_no_such_chain(
        "Another app is currently holding the xtables lock."
    ));

    let input_rules = "\
-A INPUT -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A INPUT -p tcp -m tcp --dport 9443 -m comment --comment \"AWGM_TG_MTPROTO_WAN\" -j ACCEPT
-A INPUT -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN_EXTRA -j ACCEPT
-A INPUT -p tcp -m tcp --dport 9443 -m comment --comment \"AWGM_TG_MTPROTO_WAN foreign\" -j ACCEPT
-A INPUT -p tcp -m tcp --dport 2053 -m comment --comment AWGM_REALITY_WAN -j ACCEPT
";
    let in_dels = plan_wan_rule_deletions("INPUT", input_rules, Some(9443), Some(&allowed));
    assert_eq!(in_dels.len(), 2);
    assert_eq!(
        in_dels[0],
        [
            "-D",
            "INPUT",
            "-p",
            "tcp",
            "-m",
            "tcp",
            "--dport",
            "8443",
            "-m",
            "comment",
            "--comment",
            DIRECT_WAN_RULE_LABEL,
            "-j",
            "ACCEPT"
        ]
    );
    assert_eq!(
        in_dels[1],
        [
            "-D",
            "INPUT",
            "-p",
            "tcp",
            "-m",
            "tcp",
            "--dport",
            "9443",
            "-m",
            "comment",
            "--comment",
            DIRECT_WAN_RULE_LABEL,
            "-j",
            "ACCEPT"
        ]
    );

    let pub_rules = "\
-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 8443 -m comment --comment \"AWGM_TG_MTPROTO_WAN\" -j ACCEPT
-A _NDM_IP_PUBLIC -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A _NDM_IP_PUBLIC -i br1 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN_OTHER -j ACCEPT
-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 9443 -m comment --comment \"AWGM_TG_MTPROTO_WAN custom\" -j ACCEPT
-A _NDM_IP_PUBLIC -p tcp -m tcp --dport 9009 -m comment --comment AWGM_INGRESS_WAN -j ACCEPT
";
    assert_eq!(
        plan_wan_rule_deletions("_NDM_IP_PUBLIC", pub_rules, Some(9443), Some(&allowed)).len(),
        3
    );
    assert_eq!(
        plan_wan_rule_deletions("_NDM_IP_PUBLIC", pub_rules, Some(9443), None).len(),
        3
    );
    assert_eq!(
        plan_wan_rule_deletions(
            "_NDM_IP_PUBLIC",
            pub_rules,
            Some(9443),
            Some(&BTreeSet::new())
        )
        .len(),
        4
    );

    let hook = render_direct_wan_hook(9443);
    assert!(is_owned_direct_wan_hook_content(&hook));
    assert!(hook.contains("PORT=\"9443\""));
    assert!(hook.contains(DIRECT_WAN_HOOK_MARKER));
    assert!(hook.contains("[ -n \"$AWGM_SYNC\" ] || exit 0"));
    assert!(!hook.contains("-I INPUT"));
    assert!(!hook.contains("-C INPUT"));
}

// Case 09 (Rust 3.0): классификация здоровья выходов, каталог и разрешение выходов мастера.
#[test]
fn p9egress_09_egress_catalog_health_and_resolve_edge_cases() {
    assert_eq!(classify_upstream_health(&[]), UpstreamHealthStatus::Ok);
    assert_eq!(
        classify_upstream_health(&[
            UpstreamProbeOutcome {
                interface_up: true,
                dc_reachable: true,
            },
            UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: true,
            },
        ]),
        UpstreamHealthStatus::Degraded
    );
    assert_eq!(
        classify_upstream_health(&[UpstreamProbeOutcome {
            interface_up: false,
            dc_reachable: false,
        }]),
        UpstreamHealthStatus::InterfaceDown
    );

    assert!(is_firc_router_egress(" firc:router "));
    assert!(is_firc_router_egress("router"));
    assert!(is_legacy_egress("mihomo:1099"));
    assert!(is_legacy_egress(" socks "));

    let tunnels = [
        TunnelSnapshot {
            id: "system:Wireguard0".to_owned(),
            name: "Sys WG".to_owned(),
            kind: "system".to_owned(),
            iface: "Wireguard0".to_owned(),
            kernel_iface: Some("nwg0".to_owned()),
            is_server: false,
            available: true,
            status: "running".to_owned(),
            kernel_link_up: Some(true),
        },
        TunnelSnapshot {
            id: "system:Wireguard1".to_owned(),
            name: "Unresolved Sys".to_owned(),
            kind: "system".to_owned(),
            iface: "Wireguard1".to_owned(),
            kernel_iface: None,
            is_server: false,
            available: true,
            status: "running".to_owned(),
            kernel_link_up: None,
        },
        TunnelSnapshot {
            id: "t-down".to_owned(),
            name: "Down Link".to_owned(),
            kind: "kernel".to_owned(),
            iface: "OpkgTun2".to_owned(),
            kernel_iface: Some("opkgtun2".to_owned()),
            is_server: false,
            available: true,
            status: "running".to_owned(),
            kernel_link_up: Some(false),
        },
        TunnelSnapshot {
            id: "srv-1".to_owned(),
            name: "Server WG".to_owned(),
            kind: "awg".to_owned(),
            iface: "nwg9".to_owned(),
            kernel_iface: Some("nwg9".to_owned()),
            is_server: true,
            available: true,
            status: "running".to_owned(),
            kernel_link_up: Some(true),
        },
    ];

    let opts = list_egress_options(&tunnels, &["srv-1", "mihomo:1099", "gone-tun"], 11);
    assert_eq!(opts[0].id, "direct");
    assert_eq!(opts[0].kind, EgressOptionKind::Direct);
    assert_eq!(opts[0].generation, 11);

    let srv_opt = opts.iter().find(|o| o.id == "srv-1").unwrap();
    assert!(srv_opt.current);
    assert_eq!(srv_opt.state, EgressOptionState::Unsupported);
    assert!(!srv_opt.available);

    let unres_opt = opts.iter().find(|o| o.id == "system:Wireguard1").unwrap();
    assert_eq!(unres_opt.state, EgressOptionState::Degraded);
    assert!(!unres_opt.available);

    let legacy_opt = opts.iter().find(|o| o.id == "mihomo:1099").unwrap();
    assert_eq!(legacy_opt.kind, EgressOptionKind::Socks);
    assert_eq!(legacy_opt.state, EgressOptionState::Unsupported);

    let gone_opt = opts.iter().find(|o| o.id == "gone-tun").unwrap();
    assert_eq!(gone_opt.state, EgressOptionState::Unavailable);

    assert_eq!(resolve_egress("", &tunnels), Ok(ResolvedEgress::Direct));
    assert_eq!(
        resolve_egress("Wireguard0", &tunnels),
        Ok(ResolvedEgress::Interface("nwg0".to_owned()))
    );
    assert_eq!(
        resolve_egress("Wireguard1", &tunnels),
        Err(EgressError::MissingKernelInterface {
            tunnel_id: "system:Wireguard1".to_owned()
        })
    );
    assert_eq!(
        resolve_egress("t-down", &tunnels),
        Err(EgressError::InterfaceDown {
            iface: "opkgtun2".to_owned()
        })
    );
    assert!(matches!(
        resolve_egress("srv-1", &tunnels),
        Err(EgressError::InternalOrServerInterface { .. })
    ));
    assert_eq!(
        resolve_egress("firc:router", &tunnels),
        Err(EgressError::FircRouterRetired)
    );
    assert!(matches!(
        resolve_egress("socks", &tunnels),
        Err(EgressError::LegacyEgressRetired { .. })
    ));
}

#[derive(Default)]
struct InMemoryDirectRuntime {
    state: DirectRuntimeState,
    applied_ports: Vec<(bool, u16)>,
    restored_ports: Vec<(bool, u16)>,
    readiness_calls: std::cell::Cell<usize>,
    fail_readiness: Option<String>,
}

impl DirectRuntimeController for InMemoryDirectRuntime {
    fn capture_state(&self) -> DirectRuntimeState {
        self.state
    }

    fn apply_config(&mut self, cfg: &TelegramConfig) -> Result<(), String> {
        self.applied_ports
            .push((cfg.enabled, cfg.effective_direct_port()));
        self.state = DirectRuntimeState {
            direct_running: cfg.is_direct_enabled(),
            raw_running: cfg.is_raw_enabled(),
            web_running: cfg.is_web_enabled(),
        };
        Ok(())
    }

    fn check_readiness(&self, _cfg: &TelegramConfig) -> Result<(), String> {
        self.readiness_calls.set(self.readiness_calls.get() + 1);
        if let Some(err) = &self.fail_readiness {
            return Err(err.clone());
        }
        Ok(())
    }

    fn restore_config(
        &mut self,
        prev: &TelegramConfig,
        prior: DirectRuntimeState,
    ) -> Result<(), String> {
        self.restored_ports
            .push((prev.enabled, prev.effective_direct_port()));
        self.state = prior;
        Ok(())
    }
}

#[derive(Default)]
struct InMemoryFirewall {
    calls: Vec<(u16, bool)>,
    fail_on_port: Option<u16>,
    fail_on_close: bool,
}

impl WanFirewallSync for InMemoryFirewall {
    fn sync_direct_wan(
        &mut self,
        port: u16,
        enabled: bool,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
        self.calls.push((port, enabled));
        if enabled && self.fail_on_port == Some(port) {
            return Err(WanFirewallError::NoPublicChain);
        }
        if !enabled && self.fail_on_close {
            return Err(WanFirewallError::CleanupFailed {
                details: "xtables lock".to_owned(),
            });
        }
        Ok(if enabled {
            WanFirewallSyncOutcome::Opened { port }
        } else {
            WanFirewallSyncOutcome::Closed
        })
    }
}

// Case 10 (Rust 3.0): переходы прямого порта, сходимость WAN, инспекция и защита владения хуком.
#[test]
fn p9egress_10_wan_firewall_transitions_and_ownership_guards() {
    assert!(is_owned_direct_wan_hook_name(DEFAULT_DIRECT_WAN_HOOK_NAME));
    for bad in [
        "68-awgm-tg-mtproto-wan.sh",
        "62-awgm-listen-ports.sh",
        "../68-awgm-telegram-mtproto-wan.sh",
        "68-awgm-telegram-.sh",
    ] {
        assert!(!is_owned_direct_wan_hook_name(bad));
    }
    assert!(!is_owned_direct_wan_hook_content("#!/bin/sh\necho foreign\n"));

    let policy = PortPolicy::go_reference_reserved();
    let cfg_8443 = TelegramConfig {
        enabled: true,
        scenario: Scenario::DirectFakeTls,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        ..TelegramConfig::default()
    };
    let cfg_9443 = TelegramConfig {
        direct_port: 9443,
        ..cfg_8443.clone()
    };
    assert_eq!(desired_direct_wan_target(&cfg_8443), (8443, true));
    assert_eq!(
        desired_direct_wan_target(&TelegramConfig {
            enabled: false,
            ..cfg_8443.clone()
        }),
        (0, false)
    );

    // Отказ при смене порта на WAN откатывает исполнителей и WAN-файрвол без вызова commit.
    let mut rt = InMemoryDirectRuntime {
        state: DirectRuntimeState {
            direct_running: true,
            raw_running: false,
            web_running: false,
        },
        ..InMemoryDirectRuntime::default()
    };
    let mut fw = InMemoryFirewall {
        fail_on_port: Some(9443),
        ..InMemoryFirewall::default()
    };
    let mut committed = false;
    let err = apply_direct_port_transition(&cfg_8443, &cfg_9443, &policy, &mut rt, &mut fw, |_| {
        committed = true;
        Ok(())
    })
    .expect_err("сбой открытия нового порта обязан откатить операцию");
    assert!(matches!(
        err,
        DirectPortTransitionError::WanFirewallOpen { port: 9443, .. }
    ));
    assert!(!committed);
    assert_eq!(fw.calls, [(9443, true), (8443, true)]);
    assert_eq!(rt.applied_ports, [(true, 9443)]);
    assert_eq!(rt.restored_ports, [(true, 8443)]);

    // Отказ закрытия WAN при остановке не блокирует переход и фиксируется в direct_wan_error.
    let cfg_off = TelegramConfig {
        enabled: false,
        ..cfg_8443.clone()
    };
    let mut fw_close_err = InMemoryFirewall {
        fail_on_close: true,
        ..InMemoryFirewall::default()
    };
    let rep = apply_direct_port_transition(
        &cfg_8443,
        &cfg_off,
        &policy,
        &mut rt,
        &mut fw_close_err,
        |_| Ok(()),
    )
    .expect("сбой закрытия WAN не должен блокировать остановку");
    assert!(rep.wan_outcome.is_none());
    assert!(
        rep.direct_wan_error
            .as_deref()
            .is_some_and(|e| e.contains("xtables lock"))
    );
    assert_eq!(rt.applied_ports, [(true, 9443), (false, 8443)]);

    // converge_direct_on_start: сбой readiness останавливает исполнителей и закрывает WAN.
    let mut rt_bad = InMemoryDirectRuntime {
        fail_readiness: Some("listener not ready".to_owned()),
        ..InMemoryDirectRuntime::default()
    };
    let mut fw_start = InMemoryFirewall::default();
    let start_err = converge_direct_on_start(&cfg_8443, &mut rt_bad, &mut fw_start)
        .expect_err("сбой readiness обязан откатить старт");
    assert!(matches!(
        start_err,
        DirectPortTransitionError::Readiness { .. }
    ));
    assert_eq!(fw_start.calls, [(0, false)]);

    // reconcile_direct_wan и teardown_direct_wan.
    let rec_ok = reconcile_direct_wan(&cfg_8443, &mut fw_start);
    assert_eq!(rec_ok.wan_outcome, Some(WanFirewallSyncOutcome::Opened { port: 8443 }));
    assert!(rec_ok.direct_wan_error.is_none());
    assert_eq!(
        teardown_direct_wan(&mut fw_start),
        Ok(WanFirewallSyncOutcome::Closed)
    );

    // inspect_wan_firewall_state.
    assert_eq!(
        inspect_wan_firewall_state(0, &WanFirewallProbeInput::NetfilterDirMissing),
        Err(WanFirewallError::InvalidPort { port: 0 })
    );
    assert_eq!(
        inspect_wan_firewall_state(8443, &WanFirewallProbeInput::NetfilterDirMissing),
        Ok(DirectWanFirewallState::NotApplicable)
    );
    assert_eq!(
        inspect_wan_firewall_state(
            8443,
            &WanFirewallProbeInput::Rules {
                ndm_ip_public: Err("No chain/target/match".to_owned()),
                ndm_input: Ok(String::new()),
            }
        ),
        Ok(DirectWanFirewallState::Closed)
    );
    assert!(matches!(
        inspect_wan_firewall_state(
            8443,
            &WanFirewallProbeInput::Rules {
                ndm_ip_public: Ok(String::new()),
                ndm_input: Err("No chain/target/match".to_owned()),
            }
        ),
        Err(WanFirewallError::ProbeFailed { .. })
    ));
}

#[derive(Default)]
struct InMemoryRuntime {
    apply_mtg_calls: usize,
    state: RuntimeRunningState,
}

impl TelegramRuntimeActions for InMemoryRuntime {
    fn capture_running_state(&self) -> RuntimeRunningState {
        self.state
    }

    fn check_egress_device(&mut self, device: &str) -> Result<(), String> {
        synth_device_check(device)
    }

    fn apply_web_artifacts(&mut self, _artifacts: &StagedWebArtifacts) -> Result<(), String> {
        Ok(())
    }

    fn restore_web_artifacts(&mut self, _previous: &StagedWebArtifacts) -> Result<(), String> {
        Ok(())
    }

    fn clear_web_artifacts(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn apply_mtg(
        &mut self,
        _cfg: &TelegramConfig,
        rendered: &RenderedMtProtoConfig,
    ) -> Result<(), String> {
        self.apply_mtg_calls += 1;
        self.state.workers.direct_running = rendered.direct_enabled;
        self.state.workers.raw_running = rendered.raw_enabled;
        Ok(())
    }

    fn stop_mtg(&mut self) -> Result<(), String> {
        self.state.workers.direct_running = false;
        self.state.workers.raw_running = false;
        Ok(())
    }

    fn apply_tproxy(
        &mut self,
        cfg: &TelegramConfig,
        _artifacts: &StagedWebArtifacts,
        _restart_required: bool,
    ) -> Result<(), String> {
        self.state.workers.web_running = cfg.is_web_enabled();
        Ok(())
    }

    fn stop_tproxy(&mut self) -> Result<(), String> {
        self.state.workers.web_running = false;
        Ok(())
    }

    fn check_web_readiness(&self, _cfg: &TelegramConfig) -> Result<(), String> {
        Ok(())
    }

    fn start_mux(
        &mut self,
        listen_port: u16,
        _endpoints: &[WebProxyEndpoint],
        _active_secrets: &[MtProtoSecret],
    ) -> Result<(), String> {
        self.state.mux_running = true;
        self.state.mux_port = Some(listen_port);
        Ok(())
    }

    fn stop_mux(&mut self) -> Result<(), String> {
        self.state.mux_running = false;
        self.state.mux_port = None;
        Ok(())
    }

    fn persist_config(&mut self, _cfg: &TelegramConfig) -> Result<(), String> {
        Ok(())
    }

    fn load_last_good_config(&self) -> Result<TelegramConfig, String> {
        Ok(TelegramConfig::default())
    }
}

struct InMemoryCore {
    instance_id: Option<String>,
}

impl TelegramCoreBridge for InMemoryCore {
    fn active_connection_instance(&self) -> Option<&str> {
        self.instance_id.as_deref()
    }

    fn list_tunnels(&mut self) -> Result<Vec<CoreTunnelView>, String> {
        Ok(Vec::new())
    }

    fn list_interfaces(&mut self) -> Result<Vec<CoreInterfaceSnapshot>, String> {
        Ok(Vec::new())
    }

    fn sync_ingress_routes(&mut self, _routes: &[IngressRouteClaim]) -> Result<(), CoreIngressError> {
        Ok(())
    }

    fn revoke_ingress_routes(
        &mut self,
        _reason: ExplicitIngressRevokeReason,
    ) -> Result<(), CoreIngressError> {
        Ok(())
    }

    fn publish_invalidation(&mut self, _event: CoreResourceInvalidation) {}
}

// Case 11 (Rust 3.0): связка туннель <-> интерфейс, PingCheck через kernel_iface,
// stale-проверка system-туннелей, защита disabled-сервиса и чистый разбор `procport`.
#[test]
fn p9egress_11_core_events_linkage_and_procport_pure() {
    let dummy = MtProtoSecret::from_bytes([0x5a; 16]);
    let iface_nwg0 = CoreInterfaceSnapshot {
        id: "Wireguard0".to_owned(),
        kind: "Wireguard".to_owned(),
        description: String::new(),
        state: "up".to_owned(),
        link_up: true,
        conf: "running".to_owned(),
        address: "10.8.0.2/32".to_owned(),
        kernel: Some("nwg_ok".to_owned()),
    };

    // 1. Системный туннель с `kernel_iface: None` и ошибкой общего PingCheck ядра,
    //    при этом конфиг ссылается на имя ядра `nwg_ok`: ошибка PingCheck не должна теряться.
    let pingcheck_failed_tunnel = CoreTunnelView {
        tunnel: TunnelSnapshot {
            id: "system:Wireguard0".to_owned(),
            name: "Sys WG".to_owned(),
            kind: "system".to_owned(),
            iface: "Wireguard0".to_owned(),
            kernel_iface: None,
            is_server: false,
            available: true,
            status: "error".to_owned(),
            kernel_link_up: None,
        },
        stale: false,
        error_reason: Some("pingcheck timeout".to_owned()),
    };
    let cfg_nwg = TelegramConfig {
        enabled: true,
        scenario: Scenario::DirectFakeTls,
        upstream_device: "nwg_ok".to_owned(),
        ..TelegramConfig::default()
    };
    let mut rt = InMemoryRuntime::default();
    let resolved = resolve_upstreams_from_fetched(
        &cfg_nwg,
        std::slice::from_ref(&pingcheck_failed_tunnel),
        std::slice::from_ref(&iface_nwg0),
        &mut rt,
        &dummy,
    );
    assert_eq!(resolved.health, UpstreamHealthStatus::Degraded);
    assert_eq!(resolved.bound_upstreams.len(), 1);
    assert_eq!(resolved.bound_upstreams[0].device, "nwg_ok");
    assert!(resolved.bound_tunnels.contains("system:Wireguard0"));
    assert!(resolved.issues.iter().any(|m| m.contains("pingcheck timeout")));

    // 2. Если тот же туннель недоступен (`available = false`), ссылка на `nwg_ok` не обходит статус туннеля.
    let mut down_tunnel = pingcheck_failed_tunnel.clone();
    down_tunnel.tunnel.available = false;
    let resolved_down = resolve_upstreams_from_fetched(
        &cfg_nwg,
        std::slice::from_ref(&down_tunnel),
        std::slice::from_ref(&iface_nwg0),
        &mut rt,
        &dummy,
    );
    assert!(resolved_down.bound_upstreams.is_empty());
    assert_eq!(resolved_down.health, UpstreamHealthStatus::InterfaceDown);
    assert_eq!(
        resolved_down.blocked_dependency,
        Some(CoreDependency::Tunnel {
            id: "system:Wireguard0".to_owned()
        })
    );

    // 3. Разорванная связка: `system:Wireguard0` с пустым `iface` и несовпадающим `kernel_iface`.
    let split_brain_tunnel = CoreTunnelView::fresh(TunnelSnapshot {
        id: "system:Wireguard0".to_owned(),
        name: "Sys WG".to_owned(),
        kind: "system".to_owned(),
        iface: String::new(),
        kernel_iface: Some("nwg_other".to_owned()),
        is_server: false,
        available: true,
        status: "running".to_owned(),
        kernel_link_up: Some(true),
    });
    assert!(matches!(
        validate_tunnel_interface_linkage(&[split_brain_tunnel], std::slice::from_ref(&iface_nwg0)),
        Err(StaleFetchReason::ConflictingTunnelInterfaceLinkage { tunnel_id, .. })
            if tunnel_id == "system:Wireguard0"
    ));

    // 4. `IfaceChanged` по `Wireguard0` обнаруживает `stale = true` у `system:Wireguard0` с пустым `iface`.
    let stale_sys = CoreTunnelView {
        tunnel: TunnelSnapshot {
            id: "system:Wireguard0".to_owned(),
            name: "Sys WG".to_owned(),
            kind: "system".to_owned(),
            iface: String::new(),
            kernel_iface: Some("nwg_ok".to_owned()),
            is_server: false,
            available: true,
            status: "running".to_owned(),
            kernel_link_up: Some(true),
        },
        stale: true,
        error_reason: None,
    };
    let fetched_stale = FetchedCoreState {
        token: LocalFetchToken {
            request_generation: 1,
            connection_epoch: 1,
            connection_instance: Some("core-1".to_owned()),
        },
        tunnels: vec![stale_sys],
        interfaces: vec![iface_nwg0.clone()],
        observed_instance_after: Some("core-1".to_owned()),
    };
    let iface_ev = CoreEvent::IfaceChanged {
        id: "Wireguard0".to_owned(),
        hook: IfaceHookKind::LayerChanged,
    };
    assert_eq!(
        validate_fetched_core_state(
            &fetched_stale,
            &TelegramConfig::default(),
            FetchValidationContext {
                current_fetch_generation: 1,
                current_connection_epoch: 1,
                expected_instance: Some("core-1"),
                event: Some(&iface_ev),
            },
        ),
        Err(StaleFetchReason::TunnelMarkedStale {
            tunnel_id: "system:Wireguard0".to_owned()
        })
    );

    // 5. Прямой вызов `apply_fetched_for_core_event` при `enabled = false` возвращает NoOp и не трогает mtg.
    let mut orch = TelegramOrchestrator::new(
        TelegramConfig {
            enabled: false,
            ..TelegramConfig::default()
        },
        OrchestratorOptions::new(dummy),
    );
    orch.record_core_connected("core-1").unwrap();
    let tok = orch.begin_core_fetch(Some("core-1"));
    let fetched_ok = FetchedCoreState {
        token: tok,
        tunnels: Vec::new(),
        interfaces: vec![iface_nwg0],
        observed_instance_after: Some("core-1".to_owned()),
    };
    let mut fw = InMemoryFirewall::default();
    let mut core = InMemoryCore {
        instance_id: Some("core-1".to_owned()),
    };
    let ev_rep = orch
        .apply_fetched_for_core_event(
            &CoreEvent::TunnelChanged {
                id: "t-any".to_owned(),
            },
            fetched_ok,
            &mut CoreExecutionEnv::new(&mut rt, &mut fw, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(ev_rep.outcome, CoreEventOutcome::NoOp);
    assert_eq!(rt.apply_mtg_calls, 0);

    // 6. Чистый офлайн-разбор `procport` без обращений к файловой системе.
    assert_eq!(
        parse_listen_host_port("localhost:2398", "0.0.0.0"),
        Some(("127.0.0.1".to_owned(), 2398))
    );
    assert_eq!(
        parse_listen_host_port("[::]:8443", "127.0.0.1"),
        Some(("::".to_owned(), 8443))
    );
    assert_eq!(parse_listen_host_port("127.0.0.1:0", "127.0.0.1"), None);
    assert_eq!(SocketProto::parse("tcp"), Some(SocketProto::Tcp));
    assert_eq!(SocketProto::parse("UDP"), Some(SocketProto::Udp));
    assert_eq!(SocketProto::parse("icmp"), None);

    let matcher = AddrMatch::parse("127.0.0.1", 8443).unwrap();
    assert_eq!(matcher.port_hex(), "20FB");
    assert!(matcher.matches("0100007F:20FB"));
    assert!(matcher.matches("7F000001:20fb"));
    assert!(matcher.matches("0000000000000000FFFF00000100007F:20FB"));
    assert!(matcher.matches("00000000000000000000FFFF7F000001:20FB"));
    assert!(matcher.matches("00000000:20FB"));
    assert!(!matcher.matches("0100A8C0:20FB"));
    assert_eq!(
        AddrMatch::parse("fe80::1", 8443),
        Err(ProcPortError::UnsupportedHost {
            host: "fe80::1".to_owned()
        })
    );

    let tcp_table = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
  1: 0100007F:20FB 00000000:0000 0A 00000000:00000000 00:00000000 00000000 0 0 70001 1 00000000 100 0 0 10 0
  2: 0100007F:20FB 0100007F:9C40 01 00000000:00000000 00:00000000 00000000 0 0 70002 1 00000000 20 4 30 10 -1
";
    let inodes = collect_listener_inodes(tcp_table, SocketProto::Tcp, &matcher);
    assert_eq!(inodes.len(), 1);
    assert!(inodes.contains("70001"));

    let occ = PortOccupancy {
        proto: SocketProto::Tcp,
        host: "127.0.0.1".to_owned(),
        port: 8443,
        open: true,
        inodes: vec!["70001".to_owned()],
        owners: vec![PortOwner {
            pid: 4242,
            comm: "awgm-mod-tg".to_owned(),
        }],
        unaccounted_inodes: Vec::new(),
    };
    assert!(occ.is_exclusively_owned_by(4242));
    assert!(!occ.is_exclusively_owned_by(0));
    assert!(!occ.has_unknown_owner());
    assert!(occ.foreign_owners(4242).is_empty());
    assert_eq!(occ.foreign_owners(9999).len(), 1);
}

// Case 12 (paired with Go TestP9Egress_09_UpstreamPoolSelectionNoReplacement):
// ограниченный детерминированный взвешенный выбор без повторений (B35) без RNG и таймеров.
#[test]
fn p9egress_12_upstream_pool_selection_no_replacement() {
    use awgm_mod_telegram::egress::{
        MAX_UPSTREAM_POOL_ENTRIES, UPSTREAM_COOLDOWN_SECS, UPSTREAM_MULTI_ATTEMPT_TIMEOUT_SECS,
        UPSTREAM_SINGLE_ATTEMPT_TIMEOUT_SECS, UpstreamSelectionPool,
    };

    // 1. Пустой и полностью выключенный списки откатываются на один прямой канал `up-1`.
    let only_disabled = [direct_spec("off", "nwg0", 5, false)];
    for empty_or_disabled in [&[][..], &only_disabled[..]] {
        let pool = UpstreamSelectionPool::new(empty_or_disabled);
        assert!(!pool.is_empty());
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.entries()[0].spec().id, "up-1");
        assert_eq!(pool.entries()[0].spec().kind, UpstreamKind::Direct);
        assert_eq!(pool.entries()[0].spec().device, "");
        assert_eq!(pool.entries()[0].effective_weight(), 1);
        assert_eq!(
            pool.per_attempt_timeout_secs(),
            UPSTREAM_SINGLE_ATTEMPT_TIMEOUT_SECS
        );
        assert_eq!(pool.cooldown_secs(), UPSTREAM_COOLDOWN_SECS);
        let mut picker_calls = 0usize;
        let order = pool.select_order(NOW_UNIX, |_| {
            picker_calls += 1;
            0
        });
        assert_eq!(order, [0]);
        assert_eq!(picker_calls, 0);
    }

    // 2. Один включённый канал (+ выключенные отфильтрованы): таймаут 10 с.
    let single_pool = UpstreamSelectionPool::new(&[
        direct_spec("off-1", "nwg9", 3, false),
        direct_spec("only", "nwg0", 4, true),
    ]);
    assert_eq!(single_pool.len(), 1);
    assert_eq!(single_pool.entries()[0].spec().id, "only");
    assert_eq!(single_pool.per_attempt_timeout_secs(), 10);

    // 3. Несколько включённых каналов: таймаут 5 с, взвешенный выбор без возвращения.
    let mut pool = UpstreamSelectionPool::new(&[
        direct_spec("u1", "direct", 0, true), // weight 0 -> 1
        socks5_spec("u2", "10.0.0.2:1080", "", None, 5, true),
        direct_spec("u3", "nwg0", 2, true),
        direct_spec("u-off", "nwg1", 9, false),
    ]);
    assert_eq!(pool.len(), 3);
    assert_eq!(pool.per_attempt_timeout_secs(), UPSTREAM_MULTI_ATTEMPT_TIMEOUT_SECS);
    assert_eq!(pool.cooldown_secs(), 20);
    assert_eq!(pool.entries()[0].effective_weight(), 1);
    assert_eq!(pool.entries()[1].effective_weight(), 5);
    assert_eq!(pool.entries()[2].effective_weight(), 2);

    // Детерминированные прогоны выбора без повторений (суммарные веса [8, 7, 2] и [8, 3, 1]).
    let mut seen_totals_a = Vec::new();
    let picks_a = [0u64, 0, 0];
    let mut step_a = 0usize;
    let ord_a = pool.select_order(NOW_UNIX, |total| {
        seen_totals_a.push(total);
        let v = picks_a[step_a];
        step_a += 1;
        v
    });
    assert_eq!(seen_totals_a, [8, 7, 2]);
    assert_eq!(ord_a, [0, 1, 2]);

    let mut seen_totals_b = Vec::new();
    let picks_b = [1u64, 2, 0];
    let mut step_b = 0usize;
    let ord_b = pool.select_order(NOW_UNIX, |total| {
        seen_totals_b.push(total);
        let v = picks_b[step_b];
        step_b += 1;
        v
    });
    assert_eq!(seen_totals_b, [8, 3, 1]);
    assert_eq!(ord_b, [1, 2, 0]);

    // Выброс за пределы total_weight безопасно ограничивается по модулю и даёт точную перестановку.
    let picks_c = [7u64, 5, 99];
    let mut step_c = 0usize;
    let ord_c = pool.select_order(NOW_UNIX, |_| {
        let v = picks_c[step_c];
        step_c += 1;
        v
    });
    assert_eq!(ord_c, [2, 1, 0]);

    // 4. Охлаждение на 20 с: исправный идёт первым, охлаждающиеся — по возрастанию cooldown_until.
    pool.mark_failure(0, NOW_UNIX - 10); // u1 до NOW + 10
    pool.mark_failure(1, NOW_UNIX); // u2 до NOW + 20
    assert_eq!(pool.entries()[0].cooldown_until_secs(), Some(NOW_UNIX + 10));
    assert_eq!(pool.entries()[1].cooldown_until_secs(), Some(NOW_UNIX + 20));
    assert!(pool.entries()[0].is_cooling(NOW_UNIX));
    assert!(pool.entries()[1].is_cooling(NOW_UNIX));
    assert!(!pool.entries()[2].is_cooling(NOW_UNIX));

    let ids_now: Vec<&str> = pool
        .select_specs(NOW_UNIX, |_| 0)
        .into_iter()
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(ids_now, ["u3", "u1", "u2"]);

    // В момент NOW + 10 охлаждение u1 истекло (<= now): u1 и u3 исправны, u2 всё ещё охлаждается.
    let ids_after_10: Vec<&str> = pool
        .select_specs(NOW_UNIX + 10, |_| 0)
        .into_iter()
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(ids_after_10.len(), 3);
    assert_eq!(ids_after_10[2], "u2");
    assert_eq!(
        BTreeSet::from([ids_after_10[0], ids_after_10[1]]),
        BTreeSet::from(["u1", "u3"])
    );

    // Все три канала охлаждаются с разными сроками: строгий порядок по возрастанию.
    pool.mark_failure(1, NOW_UNIX - 15); // u2 до NOW + 5
    pool.mark_failure(2, NOW_UNIX - 8); // u3 до NOW + 12
    pool.mark_failure(0, NOW_UNIX); // u1 до NOW + 20
    let ids_all_cooling: Vec<&str> = pool
        .select_specs(NOW_UNIX, |_| 0)
        .into_iter()
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(ids_all_cooling, ["u2", "u3", "u1"]);

    // Успех сбрасывает охлаждение канала.
    pool.mark_success(1);
    assert!(!pool.entries()[1].is_cooling(NOW_UNIX));
    assert_eq!(pool.entries()[1].cooldown_until_secs(), None);
    let ids_after_recover: Vec<&str> = pool
        .select_specs(NOW_UNIX, |_| 0)
        .into_iter()
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(ids_after_recover, ["u2", "u3", "u1"]);

    // 5. Верхняя граница числа записей пула: не более MAX_UPSTREAM_POOL_ENTRIES без повторений.
    let many: Vec<UpstreamSpec> = (0..(MAX_UPSTREAM_POOL_ENTRIES + 10))
        .map(|i| direct_spec(&format!("u-{i}"), "direct", 1, true))
        .collect();
    let bounded = UpstreamSelectionPool::new(&many);
    assert_eq!(bounded.len(), MAX_UPSTREAM_POOL_ENTRIES);
    let perm = bounded.select_order(NOW_UNIX, |total| total / 2);
    assert_eq!(perm.len(), MAX_UPSTREAM_POOL_ENTRIES);
    let unique: BTreeSet<usize> = perm.into_iter().collect();
    assert_eq!(unique.len(), MAX_UPSTREAM_POOL_ENTRIES);
}

// Case 13 (paired with Go TestP9Egress_10_DisabledServicePortBehavior):
// чистое поведение портов, переходов и стартовой сходимости при выключенном сервисе.
#[test]
fn p9egress_13_disabled_service_port_behavior() {
    let policy = PortPolicy::go_reference_reserved();

    // 1. Выключенный конфиг пропускает проверки коллизий портов и некорректного cover_upstream.
    let disabled_colliding = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        listen_port: 8443,
        direct_port: 8443,
        cover_upstream: "https://not-loopback.example/bad".to_owned(),
        endpoints: vec![
            ep_spec("ep-1", "a.example.com", 8084, 8086, false, true),
            ep_spec("ep-2", "b.example.com", 8084, 8086, false, true),
        ],
        ..TelegramConfig::default()
    };
    assert!(validate_ports_and_upstreams(&disabled_colliding).is_ok());

    // 2. Выключенный сервис с сохранённым legacy-портом 443: добавление direct_host и сброс в 0 разрешены,
    //    явная смена на недопустимый порт отклоняется.
    let stored_disabled_443 = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        direct_port: 443,
        ..TelegramConfig::default()
    };
    let mut disabled_add_host = stored_disabled_443.clone();
    disabled_add_host.direct_host = "203.0.113.10".to_owned();
    assert!(!disabled_add_host.opens_direct_wan());
    assert!(!opens_direct_wan_anew(&stored_disabled_443, &disabled_add_host));
    assert!(
        validate_direct_port_transition(&stored_disabled_443, &disabled_add_host, &policy).is_ok()
    );

    let mut disabled_reset_zero = stored_disabled_443.clone();
    disabled_reset_zero.direct_port = 0;
    assert!(
        validate_direct_port_transition(&stored_disabled_443, &disabled_reset_zero, &policy)
            .is_ok()
    );

    let disabled_valid = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        direct_port: 8443,
        ..TelegramConfig::default()
    };
    for bad_port in [443u16, 2222] {
        let mut bad_edit = disabled_valid.clone();
        bad_edit.direct_port = bad_port;
        assert!(validate_direct_port_transition(&disabled_valid, &bad_edit, &policy).is_err());
    }

    // 3. Остановка сервиса с сохранённым портом 443 не вызывает check_readiness и закрывает WAN.
    let enabled_443 = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_port: 443,
        direct_host: "203.0.113.10".to_owned(),
        ..TelegramConfig::default()
    };
    let disabled_443_stop = TelegramConfig {
        enabled: false,
        ..enabled_443.clone()
    };
    assert!(!opens_direct_wan_anew(&enabled_443, &disabled_443_stop));
    assert!(validate_direct_port_transition(&enabled_443, &disabled_443_stop, &policy).is_ok());

    let mut rt_stop = InMemoryDirectRuntime {
        state: DirectRuntimeState {
            direct_running: true,
            raw_running: true,
            web_running: true,
        },
        fail_readiness: Some("readiness must not run on disabled transition".to_owned()),
        ..InMemoryDirectRuntime::default()
    };
    let mut fw_stop = InMemoryFirewall::default();
    let mut committed = false;
    let stop_rep = apply_direct_port_transition(
        &enabled_443,
        &disabled_443_stop,
        &policy,
        &mut rt_stop,
        &mut fw_stop,
        |_| {
            committed = true;
            Ok(())
        },
    )
    .expect("остановка выключенного сервиса не должна вызывать readiness");
    assert!(committed);
    assert_eq!(rt_stop.readiness_calls.get(), 0);
    assert!(!rt_stop.state.any_running());
    assert_eq!(stop_rep.wan_outcome, Some(WanFirewallSyncOutcome::Closed));
    assert_eq!(fw_stop.calls, [(0, false)]);

    // 4. Правка выключенного конфига с сохранённым портом 443 и коллизией listen_port == 443
    //    также не вызывает readiness и закрывает WAN.
    let mut disabled_443_edit = disabled_443_stop.clone();
    disabled_443_edit.listen_port = 443;
    let mut fw_edit = InMemoryFirewall::default();
    let edit_rep = apply_direct_port_transition(
        &disabled_443_stop,
        &disabled_443_edit,
        &policy,
        &mut rt_stop,
        &mut fw_edit,
        |_| Ok(()),
    )
    .expect("правка выключенного сервиса с сохранённым портом 443 должна проходить");
    assert_eq!(rt_stop.readiness_calls.get(), 0);
    assert_eq!(edit_rep.wan_outcome, Some(WanFirewallSyncOutcome::Closed));
    assert_eq!(fw_edit.calls, [(0, false)]);

    // 5. converge_direct_on_start при enabled = false:
    //    - на холодном старте (ничего не запущено) не трогает runtime и закрывает WAN;
    //    - при остаточных работающих исполнителях останавливает их и закрывает WAN.
    let mut rt_cold = InMemoryDirectRuntime {
        fail_readiness: Some("readiness must not run on disabled start".to_owned()),
        ..InMemoryDirectRuntime::default()
    };
    let mut fw_cold = InMemoryFirewall::default();
    let cold_rep = converge_direct_on_start(&disabled_443_edit, &mut rt_cold, &mut fw_cold)
        .expect("холодный старт выключенного сервиса должен проходить");
    assert!(rt_cold.applied_ports.is_empty());
    assert_eq!(rt_cold.readiness_calls.get(), 0);
    assert_eq!(cold_rep.wan_outcome, Some(WanFirewallSyncOutcome::Closed));
    assert_eq!(fw_cold.calls, [(0, false)]);

    let mut rt_stale = InMemoryDirectRuntime {
        state: DirectRuntimeState {
            direct_running: true,
            raw_running: false,
            web_running: true,
        },
        fail_readiness: Some("readiness must not run on disabled start".to_owned()),
        ..InMemoryDirectRuntime::default()
    };
    let mut fw_stale = InMemoryFirewall::default();
    let stale_rep = converge_direct_on_start(&disabled_443_edit, &mut rt_stale, &mut fw_stale)
        .expect("старт выключенного сервиса обязан гасить остаточных исполнителей");
    assert_eq!(rt_stale.applied_ports, [(false, 443)]);
    assert_eq!(rt_stale.readiness_calls.get(), 0);
    assert!(!rt_stale.state.any_running());
    assert_eq!(stale_rep.wan_outcome, Some(WanFirewallSyncOutcome::Closed));
    assert_eq!(fw_stale.calls, [(0, false)]);
}

// Case 14 (Rust 3.0): fail-closed для неизвестного/небезопасного egress и неоднозначных псевдонимов.
#[test]
fn p9egress_14_fail_closed_unknown_egress_and_ambiguous_aliases() {
    let sys_wg0 = TunnelSnapshot {
        id: "system:Wireguard0".to_owned(),
        name: "Sys WG0".to_owned(),
        kind: "system".to_owned(),
        iface: "Wireguard0".to_owned(),
        kernel_iface: Some("nwg0".to_owned()),
        is_server: false,
        available: true,
        status: "running".to_owned(),
        kernel_link_up: Some(true),
    };
    let firc_tun = TunnelSnapshot {
        id: "firc-0".to_owned(),
        name: "FIRC Tun".to_owned(),
        kind: "firc".to_owned(),
        iface: "opkgtun0".to_owned(),
        kernel_iface: Some("ignored_kernel".to_owned()),
        is_server: false,
        available: true,
        status: "running".to_owned(),
        kernel_link_up: Some(true),
    };
    let sys_shadowed = TunnelSnapshot {
        id: "system:OpkgTun0".to_owned(),
        name: "Sys Shadowed".to_owned(),
        kind: "system".to_owned(),
        iface: "OpkgTun0".to_owned(),
        kernel_iface: Some("opkgtun0".to_owned()),
        is_server: false,
        available: true,
        status: "running".to_owned(),
        kernel_link_up: Some(true),
    };
    let lan_tun = TunnelSnapshot {
        id: "t-lan".to_owned(),
        name: "LAN Bridge".to_owned(),
        kind: "kernel".to_owned(),
        iface: "br0".to_owned(),
        kernel_iface: Some("br0".to_owned()),
        is_server: false,
        available: true,
        status: "running".to_owned(),
        kernel_link_up: Some(true),
    };

    let base_tunnels = [
        sys_wg0.clone(),
        firc_tun.clone(),
        sys_shadowed,
        lan_tun,
    ];

    // 1. Неизвестные / удалённые egress ID отклоняются fail-closed.
    for unknown in ["missing_tun_99", "system:Wireguard99", "opkgtun99"] {
        assert_eq!(
            resolve_egress(unknown, &base_tunnels),
            Err(EgressError::TunnelDegraded {
                iface: unknown.to_owned(),
                status: "unavailable".to_owned(),
            }),
            "unknown egress {unknown:?} must fail closed"
        );
    }

    // 2. Служебные, loopback и LAN-интерфейсы отклоняются как InternalOrServerInterface.
    for unsafe_id in [
        "lo",
        "LO",
        "br0",
        "BR1",
        "block",
        "reject",
        "dns",
        "wan:ISP",
        "internal:dns",
        "t-lan",
    ] {
        assert!(
            matches!(
                resolve_egress(unsafe_id, &base_tunnels),
                Err(EgressError::InternalOrServerInterface { .. })
            ),
            "unsafe egress {unsafe_id:?} must be rejected"
        );
    }

    // 3. Некорректные имена устройств отклоняются как InvalidDeviceName.
    for bad_name in [
        "bad/iface",
        "eth 0",
        "a23456789012345678901234567890123",
    ] {
        assert!(
            matches!(
                resolve_egress(bad_name, &base_tunnels),
                Err(EgressError::InvalidDeviceName { .. })
            ),
            "invalid device {bad_name:?} must be rejected"
        );
    }

    // 4. FIRC предпочитает raw_iface и канонически перекрывает system-туннель на том же opkgtun0.
    assert_eq!(
        resolve_egress("firc-0", &base_tunnels),
        Ok(ResolvedEgress::Interface("opkgtun0".to_owned()))
    );
    assert_eq!(
        resolve_egress("opkgtun0", &base_tunnels),
        Ok(ResolvedEgress::Interface("opkgtun0".to_owned()))
    );

    // 5. Каталог не создаёт фантомную missing-запись для NDMS-псевдонима "Wireguard0"
    //    и скрывает br0, если он не является текущим.
    let opts_alias = list_egress_options(&base_tunnels, &["Wireguard0"], 5);
    let wg_opt = opts_alias
        .iter()
        .find(|o| o.id == "system:Wireguard0")
        .unwrap();
    assert!(wg_opt.current);
    assert_eq!(wg_opt.iface, "nwg0");
    assert!(!opts_alias.iter().any(|o| o.owner == "missing"));
    assert!(!opts_alias.iter().any(|o| o.id == "t-lan"));

    // 6. Неоднозначные устаревшие псевдонимы отклоняются fail-closed в resolve_egress и list_egress_options.
    let stale_dup_wg = TunnelSnapshot {
        id: "t-stale".to_owned(),
        name: "Stale WG".to_owned(),
        kind: "kernel".to_owned(),
        iface: "Wireguard0".to_owned(),
        kernel_iface: Some("nwg1".to_owned()),
        is_server: false,
        available: true,
        status: "running".to_owned(),
        kernel_link_up: Some(true),
    };
    let ambiguous_tunnels = [sys_wg0.clone(), stale_dup_wg.clone()];
    assert_eq!(
        resolve_egress("Wireguard0", &ambiguous_tunnels),
        Err(EgressError::TunnelDegraded {
            iface: "Wireguard0".to_owned(),
            status: "ambiguous".to_owned(),
        })
    );
    let opts_ambig = list_egress_options(&ambiguous_tunnels, &["Wireguard0"], 7);
    assert!(
        !opts_ambig
            .iter()
            .find(|o| o.id == "system:Wireguard0")
            .unwrap()
            .current
    );
    assert!(
        !opts_ambig
            .iter()
            .find(|o| o.id == "t-stale")
            .unwrap()
            .current
    );
    let ambig_entry = opts_ambig.iter().find(|o| o.id == "Wireguard0").unwrap();
    assert_eq!(ambig_entry.owner, "ambiguous");
    assert_eq!(ambig_entry.state, EgressOptionState::Unavailable);
    assert!(!ambig_entry.available);
    assert!(ambig_entry.current);

    // FIRC + system на РАЗНЫХ разрешённых интерфейсах также неоднозначны.
    let mismatched_sys = TunnelSnapshot {
        id: "system:opkgtun0".to_owned(),
        name: "Mismatched Sys".to_owned(),
        kind: "system".to_owned(),
        iface: "opkgtun0".to_owned(),
        kernel_iface: Some("opkgtun9".to_owned()),
        is_server: false,
        available: true,
        status: "running".to_owned(),
        kernel_link_up: Some(true),
    };
    assert_eq!(
        resolve_egress("opkgtun0", &[firc_tun, mismatched_sys]),
        Err(EgressError::TunnelDegraded {
            iface: "opkgtun0".to_owned(),
            status: "ambiguous".to_owned(),
        })
    );

    // 7. events.rs: перекрёстные и effective_ndms коллизии в validate_tunnel_interface_linkage.
    let sys_empty_iface = CoreTunnelView::fresh(TunnelSnapshot {
        id: "system:Wireguard0".to_owned(),
        name: "Sys Empty Iface".to_owned(),
        kind: "system".to_owned(),
        iface: String::new(),
        kernel_iface: Some("nwg0".to_owned()),
        is_server: false,
        available: true,
        status: "running".to_owned(),
        kernel_link_up: Some(true),
    });
    assert!(matches!(
        validate_tunnel_interface_linkage(
            &[sys_empty_iface, CoreTunnelView::fresh(stale_dup_wg.clone())],
            &[],
        ),
        Err(StaleFetchReason::ConflictingDuplicateTunnelLinkage { iface, .. })
            if iface == "Wireguard0"
    ));

    let cross_tun_a = CoreTunnelView::fresh(TunnelSnapshot {
        id: "t-a".to_owned(),
        name: "A".to_owned(),
        kind: "kernel".to_owned(),
        iface: "opkgtun0".to_owned(),
        kernel_iface: Some("nwg0".to_owned()),
        is_server: false,
        available: true,
        status: "running".to_owned(),
        kernel_link_up: Some(true),
    });
    let cross_tun_b = CoreTunnelView::fresh(TunnelSnapshot {
        id: "t-b".to_owned(),
        name: "B".to_owned(),
        kind: "kernel".to_owned(),
        iface: "nwg0".to_owned(),
        kernel_iface: Some("nwg1".to_owned()),
        is_server: false,
        available: true,
        status: "running".to_owned(),
        kernel_link_up: Some(true),
    });
    assert!(matches!(
        validate_tunnel_interface_linkage(&[cross_tun_a, cross_tun_b], &[]),
        Err(StaleFetchReason::ConflictingDuplicateTunnelLinkage { iface, .. }) if iface == "nwg0"
    ));

    let iface_cross_a = CoreInterfaceSnapshot {
        id: "nwg0".to_owned(),
        kind: "Wireguard".to_owned(),
        description: String::new(),
        state: "up".to_owned(),
        link_up: true,
        conf: "running".to_owned(),
        address: "10.8.0.2/32".to_owned(),
        kernel: Some("nwg1".to_owned()),
    };
    let iface_cross_b = CoreInterfaceSnapshot {
        id: "Wireguard0".to_owned(),
        kind: "Wireguard".to_owned(),
        description: String::new(),
        state: "up".to_owned(),
        link_up: true,
        conf: "running".to_owned(),
        address: "10.8.0.3/32".to_owned(),
        kernel: Some("nwg0".to_owned()),
    };
    let cross_ifaces = [iface_cross_a, iface_cross_b];
    assert!(matches!(
        validate_tunnel_interface_linkage(&[], &cross_ifaces),
        Err(StaleFetchReason::DuplicateKernelInterface { kernel, .. }) if kernel == "nwg0"
    ));

    // 8. IfaceChanged по kernel-имени `nwg_ok` находит stale-туннель с kernel_iface: None через interfaces.
    let iface_nwg_ok = CoreInterfaceSnapshot {
        id: "Wireguard0".to_owned(),
        kind: "Wireguard".to_owned(),
        description: String::new(),
        state: "up".to_owned(),
        link_up: true,
        conf: "running".to_owned(),
        address: "10.8.0.2/32".to_owned(),
        kernel: Some("nwg_ok".to_owned()),
    };
    let stale_no_kernel = CoreTunnelView {
        tunnel: TunnelSnapshot {
            id: "system:Wireguard0".to_owned(),
            name: "Sys WG".to_owned(),
            kind: "system".to_owned(),
            iface: "Wireguard0".to_owned(),
            kernel_iface: None,
            is_server: false,
            available: true,
            status: "running".to_owned(),
            kernel_link_up: None,
        },
        stale: true,
        error_reason: None,
    };
    let fetched_stale_via_iface = FetchedCoreState {
        token: LocalFetchToken {
            request_generation: 2,
            connection_epoch: 1,
            connection_instance: Some("core-1".to_owned()),
        },
        tunnels: vec![stale_no_kernel],
        interfaces: vec![iface_nwg_ok],
        observed_instance_after: Some("core-1".to_owned()),
    };
    let ev_kernel = CoreEvent::IfaceChanged {
        id: "nwg_ok".to_owned(),
        hook: IfaceHookKind::LayerChanged,
    };
    assert_eq!(
        validate_fetched_core_state(
            &fetched_stale_via_iface,
            &TelegramConfig::default(),
            FetchValidationContext {
                current_fetch_generation: 2,
                current_connection_epoch: 1,
                expected_instance: Some("core-1"),
                event: Some(&ev_kernel),
            },
        ),
        Err(StaleFetchReason::TunnelMarkedStale {
            tunnel_id: "system:Wireguard0".to_owned()
        })
    );

    // 9. resolve_upstreams_from_fetched: fail-closed на неоднозначных псевдонимах и br0/internal/bad.
    let dummy = MtProtoSecret::from_bytes([0x5a; 16]);
    let mut rt = InMemoryRuntime::default();
    let cfg_ambig = TelegramConfig {
        enabled: true,
        scenario: Scenario::DirectFakeTls,
        upstream_device: "Wireguard0".to_owned(),
        ..TelegramConfig::default()
    };
    let ambig_views = [
        CoreTunnelView::fresh(sys_wg0),
        CoreTunnelView::fresh(stale_dup_wg),
    ];
    let res_ambig = resolve_upstreams_from_fetched(&cfg_ambig, &ambig_views, &[], &mut rt, &dummy);
    assert!(res_ambig.bound_upstreams.is_empty());
    assert_eq!(res_ambig.health, UpstreamHealthStatus::InterfaceDown);
    assert!(res_ambig.issues.iter().any(|m| m.contains("ambiguous")));

    let cfg_ambig_iface = TelegramConfig {
        enabled: true,
        scenario: Scenario::DirectFakeTls,
        upstream_device: "nwg0".to_owned(),
        ..TelegramConfig::default()
    };
    let res_ambig_iface = resolve_upstreams_from_fetched(
        &cfg_ambig_iface,
        &[],
        &cross_ifaces,
        &mut rt,
        &dummy,
    );
    assert!(res_ambig_iface.bound_upstreams.is_empty());
    assert_eq!(res_ambig_iface.health, UpstreamHealthStatus::InterfaceDown);
    assert!(res_ambig_iface.issues.iter().any(|m| m.contains("ambiguous")));

    let iface_br0 = CoreInterfaceSnapshot {
        id: "Bridge0".to_owned(),
        kind: "Bridge".to_owned(),
        description: String::new(),
        state: "up".to_owned(),
        link_up: true,
        conf: "running".to_owned(),
        address: "192.168.1.1/24".to_owned(),
        kernel: Some("br0".to_owned()),
    };
    for bad_dev in ["br0", "Bridge0", "internal:dns", "bad/iface"] {
        let cfg_bad = TelegramConfig {
            enabled: true,
            scenario: Scenario::DirectFakeTls,
            upstream_device: bad_dev.to_owned(),
            ..TelegramConfig::default()
        };
        let res_bad = resolve_upstreams_from_fetched(
            &cfg_bad,
            &[],
            std::slice::from_ref(&iface_br0),
            &mut rt,
            &dummy,
        );
        assert!(
            res_bad.bound_upstreams.is_empty(),
            "unsafe device {bad_dev:?} must never bind"
        );
        assert_eq!(res_bad.health, UpstreamHealthStatus::InterfaceDown);
    }

    // 10. Регрессия приоритета `resolve_egress` (adapter.go:505-517 и serve_tunnels):
    //     не-системный недоступный туннель с пустым iface возвращает TunnelDegraded раньше MissingKernelInterface
    //     (для stopped и running), доступный не-системный с пустым iface — MissingKernelInterface,
    //     а системный без kernel_iface сохраняет защиту MissingKernelInterface даже при available=false.
    let kern_stopped_no_link = TunnelSnapshot {
        id: "t-kern-stopped".to_owned(),
        name: "Kern Stopped".to_owned(),
        kind: "kernel".to_owned(),
        iface: String::new(),
        kernel_iface: None,
        is_server: false,
        available: false,
        status: "stopped".to_owned(),
        kernel_link_up: None,
    };
    let native_running_no_link = TunnelSnapshot {
        id: "t-native-nolink".to_owned(),
        name: "Native Running No Link".to_owned(),
        kind: "nativewg".to_owned(),
        iface: String::new(),
        kernel_iface: None,
        is_server: false,
        available: false,
        status: "running".to_owned(),
        kernel_link_up: None,
    };
    let kern_avail_no_link = TunnelSnapshot {
        id: "t-kern-avail-nolink".to_owned(),
        name: "Kern Avail No Link".to_owned(),
        kind: "kernel".to_owned(),
        iface: String::new(),
        kernel_iface: None,
        is_server: false,
        available: true,
        status: "running".to_owned(),
        kernel_link_up: None,
    };
    let sys_stopped_unresolved = TunnelSnapshot {
        id: "system:Wireguard9".to_owned(),
        name: "Sys Unresolved Stopped".to_owned(),
        kind: "system".to_owned(),
        iface: "Wireguard9".to_owned(),
        kernel_iface: None,
        is_server: false,
        available: false,
        status: "stopped".to_owned(),
        kernel_link_up: None,
    };
    let prec_tunnels = [
        kern_stopped_no_link,
        native_running_no_link,
        kern_avail_no_link,
        sys_stopped_unresolved,
    ];
    assert_eq!(
        resolve_egress("t-kern-stopped", &prec_tunnels),
        Err(EgressError::TunnelDegraded {
            iface: String::new(),
            status: "stopped".to_owned(),
        })
    );
    assert_eq!(
        resolve_egress("t-native-nolink", &prec_tunnels),
        Err(EgressError::TunnelDegraded {
            iface: String::new(),
            status: "running".to_owned(),
        })
    );
    assert_eq!(
        resolve_egress("t-kern-avail-nolink", &prec_tunnels),
        Err(EgressError::MissingKernelInterface {
            tunnel_id: "t-kern-avail-nolink".to_owned(),
        })
    );
    assert_eq!(
        resolve_egress("system:Wireguard9", &prec_tunnels),
        Err(EgressError::MissingKernelInterface {
            tunnel_id: "system:Wireguard9".to_owned(),
        })
    );
}
