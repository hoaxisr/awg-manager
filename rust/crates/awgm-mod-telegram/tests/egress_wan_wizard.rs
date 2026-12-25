//! Тесты исходящих каналов (egress), WAN-файрвола, политик адресов и мастера (`B32`–`B37`, `B44`–`B52`, `B94`–`B105`, `B112`).

use std::collections::BTreeSet;
use std::net::IpAddr;

use awgm_mod_telegram::*;

const SYNTH_PASS: &str = "S0cks-P@ss-4821-synth";

fn socks_config() -> TelegramConfig {
    TelegramConfig {
        upstreams: vec![
            UpstreamSpec {
                id: "up-1".to_owned(),
                kind: UpstreamKind::Direct,
                device: String::new(),
                address: String::new(),
                username: String::new(),
                password: None,
                weight: 5,
                enabled: true,
            },
            UpstreamSpec {
                id: "up-socks".to_owned(),
                kind: UpstreamKind::Socks5,
                device: String::new(),
                address: "10.0.0.2:1080".to_owned(),
                username: "tguser".to_owned(),
                password: Some(SecretString::new(SYNTH_PASS)),
                weight: 1,
                enabled: true,
            },
        ],
        ..TelegramConfig::default()
    }
}

// B32, B33, B34, B36: валидация upstreams, сохранение пароля SOCKS5 только при совпадении цели,
// проверка доступности при включении/смене и классификация здоровья.
#[test]
fn b32_b33_b34_b36_upstreams_validation_password_preservation_and_health() {
    // B32: нормализация и отклонение некорректных списков.
    let norm = normalize_upstreams(&[UpstreamSpec {
        id: String::new(),
        kind: UpstreamKind::Direct,
        device: "direct".to_owned(),
        address: String::new(),
        username: String::new(),
        password: None,
        weight: 0,
        enabled: true,
    }]);
    assert_eq!(norm[0].id, "up-1");
    assert_eq!(norm[0].device, "");
    assert_eq!(norm[0].weight, 1);

    // Отказы валидации: плохой SOCKS5 адрес, вес > 65535, все выключены, длинный/плохой iface.
    assert!(matches!(
        validate_upstreams(&[UpstreamSpec {
            id: "s".to_owned(),
            kind: UpstreamKind::Socks5,
            device: String::new(),
            address: "not-host-port".to_owned(),
            username: String::new(),
            password: None,
            weight: 1,
            enabled: true,
        }]),
        Err(EgressError::InvalidSocks5Address { index: 1 })
    ));
    assert!(matches!(
        validate_upstreams(&[UpstreamSpec {
            id: "d".to_owned(),
            kind: UpstreamKind::Direct,
            device: "eth0".to_owned(),
            address: String::new(),
            username: String::new(),
            password: None,
            weight: 70_000,
            enabled: true,
        }]),
        Err(EgressError::InvalidWeight { index: 1 })
    ));
    assert!(matches!(
        validate_upstreams(&[UpstreamSpec {
            id: "d".to_owned(),
            kind: UpstreamKind::Direct,
            device: "bad/iface".to_owned(),
            address: String::new(),
            username: String::new(),
            password: None,
            weight: 1,
            enabled: true,
        }]),
        Err(EgressError::InvalidDeviceName { .. })
    ));
    assert!(matches!(
        validate_upstreams(&[UpstreamSpec {
            id: "d".to_owned(),
            kind: UpstreamKind::Direct,
            device: "eth0".to_owned(),
            address: String::new(),
            username: String::new(),
            password: None,
            weight: 1,
            enabled: false,
        }]),
        Err(EgressError::NoEnabledUpstream)
    ));

    // B33: TestUpdateConfig_PreservesRedactedSocks5Password / DoesNotReuse / ExplicitReplaces.
    let stored = socks_config().upstreams;
    let mut same_target = stored.clone();
    same_target[1].password = None;
    same_target[1].weight = 3;
    let preserved = preserve_upstream_passwords(same_target, &stored);
    assert_eq!(
        preserved[1].password.as_ref().map(SecretString::expose),
        Some(SYNTH_PASS)
    );
    assert_eq!(preserved[1].weight, 3);

    // Изменение адреса, логина или id сбрасывает прежний пароль.
    for mut changed in [stored.clone(), stored.clone(), stored.clone()] {
        changed[1].password = None;
        let _ = &mut changed;
    }
    let mut changed_addr = stored.clone();
    changed_addr[1].password = None;
    changed_addr[1].address = "203.0.113.9:1080".to_owned();
    assert!(preserve_upstream_passwords(changed_addr, &stored)[1].password.is_none());

    let mut changed_user = stored.clone();
    changed_user[1].password = None;
    changed_user[1].username = "other".to_owned();
    assert!(preserve_upstream_passwords(changed_user, &stored)[1].password.is_none());

    let mut changed_id = stored.clone();
    changed_id[1].password = None;
    changed_id[1].id = "up-new".to_owned();
    assert!(preserve_upstream_passwords(changed_id, &stored)[1].password.is_none());

    let mut explicit_pass = stored.clone();
    explicit_pass[1].password = Some(SecretString::new("new-pass"));
    assert_eq!(
        preserve_upstream_passwords(explicit_pass, &stored)[1]
            .password
            .as_ref()
            .map(SecretString::expose),
        Some("new-pass")
    );

    // B34: проверка egress только при включении или изменении списка; достаточно одного живого.
    assert!(!should_validate_egress_on_transition(true, false, &stored, &stored));
    assert!(!should_validate_egress_on_transition(true, true, &stored, &stored));
    assert!(should_validate_egress_on_transition(false, true, &stored, &stored));

    let mixed = vec![
        UpstreamSpec {
            id: "u-bad".to_owned(),
            kind: UpstreamKind::Direct,
            device: "nwg_down".to_owned(),
            address: String::new(),
            username: String::new(),
            password: None,
            weight: 5,
            enabled: true,
        },
        UpstreamSpec {
            id: "u-wan".to_owned(),
            kind: UpstreamKind::Direct,
            device: String::new(),
            address: String::new(),
            username: String::new(),
            password: None,
            weight: 1,
            enabled: true,
        },
    ];
    assert!(validate_enabled_upstreams_reachability(&mixed, |_| Err("down".to_owned())).is_ok());
    assert!(matches!(
        validate_enabled_upstreams_reachability(&mixed[..1], |_| Err("down".to_owned())),
        Err(EgressError::AllUpstreamsUnavailable { .. })
    ));

    // B36: классификация здоровья выходов.
    assert_eq!(
        classify_upstream_health(&[
            UpstreamProbeOutcome {
                interface_up: true,
                dc_reachable: true,
            },
            UpstreamProbeOutcome {
                interface_up: true,
                dc_reachable: true,
            },
        ]),
        UpstreamHealthStatus::Ok
    );
    assert_eq!(
        classify_upstream_health(&[
            UpstreamProbeOutcome {
                interface_up: true,
                dc_reachable: true,
            },
            UpstreamProbeOutcome {
                interface_up: true,
                dc_reachable: false,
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
}

// B37: TestAdapter_ListOptions, TestAdapter_Resolve, TestAdapter_SystemTunnelResolvesKernelIface.
#[test]
fn b37_egress_catalog_and_resolution() {
    let tunnels = vec![
        TunnelSnapshot {
            id: "system:Wireguard0".to_owned(),
            name: "Work VPN".to_owned(),
            kind: "system".to_owned(),
            iface: "Wireguard0".to_owned(),
            kernel_iface: Some("nwg0".to_owned()),
            is_server: false,
            available: true,
            status: "running".to_owned(),
            kernel_link_up: Some(true),
        },
        TunnelSnapshot {
            id: "srv-wg".to_owned(),
            name: "WG Server".to_owned(),
            kind: "awg".to_owned(),
            iface: "nwg9".to_owned(),
            kernel_iface: Some("nwg9".to_owned()),
            is_server: true,
            available: true,
            status: "running".to_owned(),
            kernel_link_up: Some(true),
        },
    ];

    let opts = list_egress_options(&tunnels, &["mihomo:1099", "deleted-tun"], 7);
    assert_eq!(opts[0].id, "direct");
    assert_eq!(opts[0].name, "Напрямую в интернет");
    // Серверный туннель скрыт, если не выбран текущим.
    assert!(!opts.iter().any(|o| o.id == "srv-wg"));
    // Системный туннель разрешён в nwg0.
    let sys = opts.iter().find(|o| o.id == "system:Wireguard0").unwrap();
    assert_eq!(sys.iface, "nwg0");
    assert!(sys.available);
    // Текущие удалённый и устаревший выходы сохраняются в каталоге с пометкой current.
    let legacy = opts.iter().find(|o| o.id == "mihomo:1099").unwrap();
    assert!(legacy.current);
    assert_eq!(legacy.state, EgressOptionState::Unsupported);
    let missing = opts.iter().find(|o| o.id == "deleted-tun").unwrap();
    assert!(missing.current);
    assert_eq!(missing.state, EgressOptionState::Unavailable);

    // Разрешение выходов.
    assert_eq!(resolve_egress("", &tunnels).unwrap(), ResolvedEgress::Direct);
    assert_eq!(
        resolve_egress("direct", &tunnels).unwrap(),
        ResolvedEgress::Direct
    );
    assert_eq!(
        resolve_egress("Wireguard0", &tunnels).unwrap(),
        ResolvedEgress::Interface("nwg0".to_owned())
    );
    assert_eq!(
        resolve_egress("firc:router", &tunnels),
        Err(EgressError::FircRouterRetired)
    );
    assert_eq!(
        resolve_egress("router", &tunnels),
        Err(EgressError::FircRouterRetired)
    );
    assert!(matches!(
        resolve_egress("mihomo:1099", &tunnels),
        Err(EgressError::LegacyEgressRetired { .. })
    ));
    assert!(matches!(
        resolve_egress("srv-wg", &tunnels),
        Err(EgressError::InternalOrServerInterface { .. })
    ));
}

// B45, B46, B47, B48, B49, B52: парсинг WAN-интерфейсов, генерация хука, очистка правил и инспекция.
#[test]
fn b45_b46_b47_b48_b49_b52_wan_firewall_logic() {
    let ndm_input = "\
-N _NDM_INPUT
-A _NDM_INPUT -i eth3 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i br0 -m ndmslin --slin 1 (private) -j _NDM_IP_PRIVATE
-A _NDM_INPUT -i br1 -m ndmslin --slin 2 (protected) -j _NDM_IP_PROTECT
-A _NDM_INPUT -i qmi_br0 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i ppp0 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT ! -i eth9 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i opkgtun10 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i t2s0 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i nwg2 -j _NDM_IP_PUBLIC
";
    assert_eq!(
        parse_public_wan_ifaces(ndm_input),
        vec!["eth3", "qmi_br0", "ppp0"]
    );

    // B46, B47: отрисовка POSIX shell-хука.
    let hook = render_direct_wan_hook(8443);
    for expected in [
        r#"PORT="8443""#,
        r#"CMT="AWGM_TG_MTPROTO_WAN""#,
        r#"[ "$type" = "ip6tables" ] && exit 0"#,
        r#"[ "$table" = "filter" ] || [ -z "$table" ] || exit 0"#,
        r#"[ -n "$AWGM_SYNC" ] || exit 0"#,
        "xt_comment.ko",
        "_NDM_IP_PUBLIC",
    ] {
        assert!(hook.contains(expected), "в хуке отсутствует {expected}");
    }
    assert!(!hook.contains("-I INPUT"));

    // B48: удаление только точных правил AWGM_TG_MTPROTO_WAN (включая старые без -i),
    // без затрагивания AWGM_REALITY_WAN / AWGM_INGRESS_WAN / префиксных совпадений.
    let pub_rules = r#"
-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 8443 -m comment --comment "AWGM_TG_MTPROTO_WAN" -j ACCEPT
-A _NDM_IP_PUBLIC -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN_OTHER -j ACCEPT
-A _NDM_IP_PUBLIC -p tcp -m tcp --dport 9009 -m comment --comment AWGM_INGRESS_WAN -j ACCEPT
"#;
    let keep_ifaces: BTreeSet<String> = ["eth3".to_owned(), "qmi_br0".to_owned()].into_iter().collect();
    let dels = plan_wan_rule_deletions("_NDM_IP_PUBLIC", pub_rules, Some(9443), Some(&keep_ifaces));
    assert_eq!(dels.len(), 2);
    assert!(dels[0].contains(&"8443".to_owned()));
    assert!(!dels[1].contains(&"-i".to_owned()));

    // B52: инспекция состояний NotApplicable / Open / Closed / Unknown.
    assert_eq!(
        inspect_wan_firewall_state(8443, &WanFirewallProbeInput::NetfilterDirMissing).unwrap(),
        DirectWanFirewallState::NotApplicable
    );
    assert!(inspect_wan_firewall_state(
        8443,
        &WanFirewallProbeInput::NetfilterDirError("permission denied".to_owned())
    )
    .is_err());

    let open_rules =
        "-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n";
    assert_eq!(
        inspect_wan_firewall_state(
            9443,
            &WanFirewallProbeInput::Rules {
                ndm_ip_public: Ok(open_rules.to_owned()),
                ndm_input: Ok(ndm_input.to_owned()),
            }
        )
        .unwrap(),
        DirectWanFirewallState::Open
    );

    // Правило только на br1/opkgtun10 или с суженным -s не считается открытым WAN.
    let bad_scope = "-A _NDM_IP_PUBLIC -i qmi_br0 -s 1.2.3.4/32 -p tcp --dport 9443 -j ACCEPT\n\
                     -A _NDM_IP_PUBLIC -i br1 -p tcp --dport 9443 -j ACCEPT\n";
    assert_eq!(
        inspect_wan_firewall_state(
            9443,
            &WanFirewallProbeInput::Rules {
                ndm_ip_public: Ok(bad_scope.to_owned()),
                ndm_input: Ok(ndm_input.to_owned()),
            }
        )
        .unwrap(),
        DirectWanFirewallState::Closed
    );

    // B49: распознавание отсутствующей цепочки.
    assert!(is_iptables_no_such_chain("iptables: No chain/target/match by that name."));
}

// B94, B95, B97, B104, B105, B112: мастер, политики адресов и классификация проверок.
#[test]
fn b94_b95_b97_b104_b105_wizard_and_address_policies() {
    let policy = PortPolicy::default();

    // B94: 4 CDN-профиля и генерация DNS-записей.
    assert_eq!(list_cdn_profiles().len(), 4);
    let rec_a = suggest_dns_record(CdnProfileId::CdnGet, "tg.example.com", "203.0.113.10").unwrap();
    assert_eq!(rec_a.record_type, "A");
    assert!(rec_a.proxied);
    let rec_cname =
        suggest_dns_record(CdnProfileId::Direct, "tg.example.com", "home.example.com").unwrap();
    assert_eq!(rec_cname.record_type, "CNAME");
    assert!(!rec_cname.proxied);

    // B95: direct_fake_tls запрещает KeenDNS и не-direct профиль CDN.
    let direct_with_kd = WizardDesiredRequest {
        scenario: Scenario::DirectFakeTls,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        tls_domain: "ya.ru".to_owned(),
        keendns_label: "myproxy".to_owned(),
        ..WizardDesiredRequest::default()
    };
    assert_eq!(
        validate_wizard_desired(&direct_with_kd, &policy, &[]),
        Err(WizardError::KeenDnsForbiddenForDirectOnly)
    );

    let direct_with_cdn = WizardDesiredRequest {
        scenario: Scenario::DirectFakeTls,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        tls_domain: "ya.ru".to_owned(),
        cdn_profile: Some(CdnProfileId::CdnGet),
        ..WizardDesiredRequest::default()
    };
    assert!(matches!(
        validate_wizard_desired(&direct_with_cdn, &policy, &[]),
        Err(WizardError::IncompatibleCdnProfile { .. })
    ));

    // B95: connection_way=cdn запрещает профиль direct.
    let cdn_way_direct_prof = WizardDesiredRequest {
        scenario: Scenario::CdnHttp,
        public_domain: "tg.example.com".to_owned(),
        connection_way: "cdn".to_owned(),
        cdn_profile: Some(CdnProfileId::Direct),
        ..WizardDesiredRequest::default()
    };
    assert!(matches!(
        validate_wizard_desired(&cdn_way_direct_prof, &policy, &[]),
        Err(WizardError::IncompatibleCdnProfile { .. })
    ));

    // B95: валидный dual-сценарий.
    let dual_req = WizardDesiredRequest {
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        tls_domain: "ya.ru".to_owned(),
        public_domain: "tg.example.com, tg2.example.com".to_owned(),
        connection_way: "cdn".to_owned(),
        cdn_profile: Some(CdnProfileId::CdnGet),
        ..WizardDesiredRequest::default()
    };
    let desired = validate_wizard_desired(&dual_req, &policy, &[]).unwrap();
    assert_eq!(desired.public_hostnames, vec!["tg.example.com", "tg2.example.com"]);
    assert!(desired.opens_direct_wan);

    // B97, B104, B105: политика адресов (облачный KeenDNS → Blocked, CGNAT/серый WAN/AAAA/несовпадение WAN → Warning).
    assert!(is_private_or_cgnat_ip_str("100.64.0.1"));
    assert!(is_private_or_cgnat_ip_str("198.18.0.1"));
    assert!(is_private_or_cgnat_ip_str("192.168.1.1"));
    assert!(is_private_or_cgnat_ip_str("fc00::1"));
    assert!(!is_private_or_cgnat_ip_str("203.0.113.10"));

    let cloud_kd = KeenDnsPolicyContext {
        state: "supported".to_owned(),
        access_mode: "cloud".to_owned(),
        base_fqdn: "myrouter.keenetic.pro".to_owned(),
        wan_address: "100.64.10.2".to_owned(),
        wan_private: true,
    };
    let cloud_checks = evaluate_direct_host_verify_checks("tg.myrouter.keenetic.pro", &[], Some(&cloud_kd));
    assert_eq!(overall_verification_status(&cloud_checks), VerificationStatus::Blocked);

    let white_kd = KeenDnsPolicyContext {
        state: "supported".to_owned(),
        access_mode: "direct".to_owned(),
        base_fqdn: "myrouter.keenetic.pro".to_owned(),
        wan_address: "203.0.113.10".to_owned(),
        wan_private: false,
    };
    let addrs: Vec<IpAddr> = vec!["198.51.100.20".parse().unwrap(), "2001:db8::1".parse().unwrap()];
    let findings = evaluate_direct_host_policy("home.example.com", &addrs, Some(&white_kd));
    assert!(findings
        .iter()
        .any(|f| f.code == AddressFindingCode::Ipv6OnIpv4OnlyWanRule));
    assert!(findings
        .iter()
        .any(|f| f.code == AddressFindingCode::DnsWanIpMismatch));

    // B97: preflight port_direct_wan.
    let preflight_no_host =
        evaluate_direct_wan_preflight_check(Scenario::Dual, "", 8443, &policy);
    assert_eq!(preflight_no_host.status, VerificationStatus::Warning);
    let preflight_ok =
        evaluate_direct_wan_preflight_check(Scenario::Dual, "203.0.113.10", 8443, &policy);
    assert_eq!(preflight_ok.status, VerificationStatus::Ok);

    // B104: verify WAN firewall states.
    assert_eq!(
        evaluate_wan_firewall_verify_check("", 8443, DirectWanFirewallState::Closed, "").status,
        VerificationStatus::NotApplicable
    );
    let closed_chk = evaluate_wan_firewall_verify_check(
        "203.0.113.10",
        8443,
        DirectWanFirewallState::Closed,
        "нет цепочки _NDM_IP_PUBLIC",
    );
    assert_eq!(closed_chk.status, VerificationStatus::Warning);
    assert!(closed_chk.message.contains("_NDM_IP_PUBLIC"));

    // B112: лимит 64 KiB и запрет неизвестных полей (включая legacy both/disableOtherService).
    let oversized = format!("{{\"publicDomain\":\"{}\"}}", "a".repeat(MAX_WIZARD_BODY_BYTES + 1));
    assert_eq!(
        WizardDesiredRequest::from_strict_json(&oversized).unwrap_err(),
        WizardError::BodyTooLarge
    );
    assert!(WizardDesiredRequest::from_strict_json(r#"{"disableOtherService":true}"#).is_err());
}

// B45, B46, B47: TestRenderDirectWANHook & TestDirectWANHook_MatchesGoParser —
// исполнение отрисованного POSIX shell-хука с изолированным fake `iptables` без эффектов на хосте.
#[cfg(unix)]
#[test]
fn b45_b46_b47_rendered_shell_hook_matches_parser_and_awgm_sync_contract() {
    use std::fs;
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static SEQ: AtomicU32 = AtomicU32::new(0);
            let base = std::env::temp_dir();
            let pid = std::process::id();
            for _ in 0..64 {
                let n = SEQ.fetch_add(1, Ordering::Relaxed);
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                let dir = base.join(format!("awgm-mod-telegram-hook-{pid}-{ts}-{n}"));
                match fs::create_dir(&dir) {
                    Ok(()) => return Self(dir),
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(err) => panic!("не удалось создать временный каталог {}: {err}", dir.display()),
                }
            }
            panic!("не удалось подобрать уникальный временный каталог без коллизии");
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let tmp = TempDir::new();
    let hook_path = tmp.0.join("68-awgm-telegram-mtproto-wan.sh");
    let log_path = tmp.0.join("iptables.log");
    let side_effects_log = tmp.0.join("side_effects.log");
    let mock_ipt = tmp.0.join("fake-iptables");

    let rendered_hook = render_direct_wan_hook(8443);
    const EXPECTED_IPTABLES_BLOCK: &str =
        "IPTABLES=/opt/sbin/iptables\n[ -x \"$IPTABLES\" ] || IPTABLES=iptables\n";
    assert_eq!(
        rendered_hook.matches(EXPECTED_IPTABLES_BLOCK).count(),
        1,
        "ожидаемый шаблон выбора /opt/sbin/iptables должен присутствовать ровно один раз"
    );

    // В тестовой копии хука явно подставляем абсолютный путь к временной подмене,
    // чтобы даже на Entware с установленным /opt/sbin/iptables не было обращения к реальному iptables.
    let quoted_mock_ipt = mock_ipt.to_string_lossy().replace('\'', "'\\''");
    let test_hook = rendered_hook.replacen(
        EXPECTED_IPTABLES_BLOCK,
        &format!("IPTABLES='{quoted_mock_ipt}'\n"),
        1,
    );
    assert!(
        !test_hook.contains("/opt/sbin/iptables"),
        "тестовая копия хука не должна ссылаться на /opt/sbin/iptables"
    );
    assert!(
        !test_hook.contains("IPTABLES=iptables"),
        "тестовая копия хука не должна откатываться к системному iptables"
    );

    fs::write(&hook_path, test_hook).unwrap();
    fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755)).unwrap();

    // Глушим потенциальные системные команды (insmod, logger) заглушками во временном каталоге.
    for cmd_name in ["insmod", "logger"] {
        let stub_path = tmp.0.join(cmd_name);
        let stub = format!(
            "#!/bin/sh\necho \"{cmd_name} $*\" >> \"{}\"\nexit 0\n",
            side_effects_log.display()
        );
        fs::write(&stub_path, stub).unwrap();
        fs::set_permissions(&stub_path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let ndm_rules = "\
-N _NDM_INPUT
-A _NDM_INPUT -i eth3 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i br0 -m ndmslin --slin 1 (private) -j _NDM_IP_PRIVATE
-A _NDM_INPUT -i br1 -m ndmslin --slin 2 (protected) -j _NDM_IP_PROTECT
-A _NDM_INPUT -i qmi_br0 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i ppp0 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT ! -i eth9 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i opkgtun10 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i t2s0 -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i nwg2 -j _NDM_IP_PUBLIC
";

    let mock_script = format!(
        r#"#!/bin/sh
echo "$*" >> "{log}"
case " $* " in
  *" -L _NDM_IP_PUBLIC "*)
    [ -n "$MOCK_NO_CHAIN" ] && exit 1
    exit 0
    ;;
  *" -S _NDM_INPUT "*)
    [ -n "$MOCK_EMPTY_WAN" ] && exit 0
    cat <<'EOFRULES'
{ndm_rules}EOFRULES
    exit 0
    ;;
  *" -C _NDM_IP_PUBLIC "*) exit 1 ;;
  *" -I _NDM_IP_PUBLIC 1 "*) exit 0 ;;
esac
exit 0
"#,
        log = log_path.display()
    );
    fs::write(&mock_ipt, mock_script).unwrap();
    fs::set_permissions(&mock_ipt, fs::Permissions::from_mode(0o755)).unwrap();

    let path_env = format!("{}:/usr/bin:/bin:/opt/bin:/opt/usr/bin", tmp.0.display());

    // 1. Штатный запуск с AWGM_SYNC=1 — вставляются правила ровно для тех же WAN-интерфейсов, что у парсера.
    let ok_out = Command::new("/bin/sh")
        .arg(&hook_path)
        .env_clear()
        .env("PATH", &path_env)
        .env("type", "iptables")
        .env("table", "filter")
        .env("AWGM_SYNC", "1")
        .output()
        .unwrap();
    assert!(
        ok_out.status.success(),
        "хук завершился с ошибкой: {}",
        String::from_utf8_lossy(&ok_out.stdout)
    );
    let logged = fs::read_to_string(&log_path).unwrap();
    for want_ifc in parse_public_wan_ifaces(ndm_rules) {
        let needle = format!(
            "-I _NDM_IP_PUBLIC 1 -i {want_ifc} -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT"
        );
        assert!(logged.contains(&needle), "нет правила {needle} в:\n{logged}");
    }
    for forbidden in ["-i br0", "-i br1", "-i eth9", "-i opkgtun10", "-i t2s0", "-i nwg2"] {
        assert!(!logged.contains(forbidden), "недопустимый интерфейс {forbidden} в:\n{logged}");
    }

    // 2. B47: без цепочки _NDM_IP_PUBLIC — при AWGM_SYNC=1 код != 0 с причиной; без AWGM_SYNC код 0.
    let sync_fail = Command::new("/bin/sh")
        .arg(&hook_path)
        .env_clear()
        .env("PATH", &path_env)
        .env("type", "iptables")
        .env("table", "filter")
        .env("AWGM_SYNC", "1")
        .env("MOCK_NO_CHAIN", "1")
        .output()
        .unwrap();
    assert!(!sync_fail.status.success());
    assert!(String::from_utf8_lossy(&sync_fail.stdout).contains("_NDM_IP_PUBLIC"));

    let ndm_ok = Command::new("/bin/sh")
        .arg(&hook_path)
        .env_clear()
        .env("PATH", &path_env)
        .env("type", "iptables")
        .env("table", "filter")
        .env("MOCK_NO_CHAIN", "1")
        .output()
        .unwrap();
    assert!(ndm_ok.status.success());

    // 3. B46: ip6tables и таблицы кроме filter пропускаются с кодом 0 без записи в iptables.
    let _ = fs::remove_file(&log_path);
    let ipv6_skip = Command::new("/bin/sh")
        .arg(&hook_path)
        .env_clear()
        .env("PATH", &path_env)
        .env("type", "ip6tables")
        .env("table", "filter")
        .env("AWGM_SYNC", "1")
        .output()
        .unwrap();
    assert!(ipv6_skip.status.success());
    assert!(!log_path.exists());
}
