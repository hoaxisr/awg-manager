//! Парные детерминированные офлайн-тесты паритета Go/Rust мастера настройки
//! для модуля `awgm-mod-telegram` (сопоставляются с `internal/serverwizard/parity9_wizard_test.go`).
//!
//! Без сетевых вызовов, файлового ввода-вывода, сокетов, подпроцессов и RNG.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Mutex;

use awgm_mod_telegram::wizard::{
    TelegramJobPhase, TelegramJobTracker, TelegramPlanState, TelegramPlanStore,
    build_telegram_change_plan, get_cdn_profile, validate_keendns_label,
};
use awgm_mod_telegram::{
    AddressFindingCode, CarrierMode, CdnProfileId, DirectWanFirewallState, EgressError,
    EgressOptionKind, EgressOptionState, KeenDnsPolicyContext, MAX_WIZARD_BODY_BYTES, PortError,
    PortOccupancy, PortOwner, PortPolicy, ProcPortError, ProcPortProbe, ResolvedEgress, Scenario,
    SocketProto, TelegramConfig, TunnelSnapshot, UpstreamKind, UpstreamSpec, VerificationCheck,
    VerificationStatus, WizardDesiredRequest, WizardError, WizardPreflightContext, evaluate_direct_host_verify_checks,
    evaluate_direct_wan_preflight_check, evaluate_wan_firewall_verify_check,
    evaluate_wizard_preflight, list_cdn_profiles, list_egress_options,
    overall_verification_status, resolve_egress, suggest_dns_record, validate_wizard_desired,
};

#[derive(Default)]
struct InMemoryProbe {
    responses: BTreeMap<(String, u16, SocketProto), Result<PortOccupancy, ProcPortError>>,
    calls: Mutex<Vec<(String, u16, SocketProto)>>,
}

impl InMemoryProbe {
    fn set_occupied(&mut self, host: &str, port: u16, owners: Vec<PortOwner>) {
        self.responses.insert(
            (host.to_owned(), port, SocketProto::Tcp),
            Ok(PortOccupancy {
                proto: SocketProto::Tcp,
                host: host.to_owned(),
                port,
                open: true,
                inodes: vec![format!("9{port}")],
                owners,
                unaccounted_inodes: Vec::new(),
            }),
        );
    }

    fn set_error(&mut self, host: &str, port: u16, detail: &str) {
        self.responses.insert(
            (host.to_owned(), port, SocketProto::Tcp),
            Err(ProcPortError::ProcReadFailed {
                path: "/synthetic/proc/net/tcp".to_owned(),
                detail: detail.to_owned(),
            }),
        );
    }

    fn recorded_calls(&self) -> Vec<(String, u16, SocketProto)> {
        self.calls.lock().expect("lock").clone()
    }
}

impl ProcPortProbe for InMemoryProbe {
    fn inspect(
        &self,
        host: &str,
        port: u16,
        proto: SocketProto,
    ) -> Result<PortOccupancy, ProcPortError> {
        self.calls
            .lock()
            .expect("lock")
            .push((host.to_owned(), port, proto));
        if let Some(resp) = self.responses.get(&(host.to_owned(), port, proto)) {
            return resp.clone();
        }
        Ok(PortOccupancy {
            proto,
            host: host.to_owned(),
            port,
            open: false,
            inodes: Vec::new(),
            owners: Vec::new(),
            unaccounted_inodes: Vec::new(),
        })
    }
}

fn sample_tunnels() -> Vec<TunnelSnapshot> {
    vec![
        TunnelSnapshot {
            id: "firc:tunvless0".into(),
            name: "Vless DE".into(),
            kind: "firc".into(),
            iface: "tunvless0".into(),
            kernel_iface: Some("tunvless0".into()),
            is_server: false,
            available: true,
            status: "up".into(),
            kernel_link_up: Some(true),
        },
        TunnelSnapshot {
            id: "system:Proxy1".into(),
            name: "Alpha VPN".into(),
            kind: "system".into(),
            iface: "Proxy1".into(),
            kernel_iface: Some("t2s1".into()),
            is_server: false,
            available: true,
            status: "up".into(),
            kernel_link_up: Some(true),
        },
        TunnelSnapshot {
            id: "system:Proxy0".into(),
            name: "Alpha VPN".into(),
            kind: "system".into(),
            iface: "Proxy0".into(),
            kernel_iface: Some("t2s0".into()),
            is_server: false,
            available: true,
            status: "up".into(),
            kernel_link_up: Some(false),
        },
        TunnelSnapshot {
            id: "system:tunvless0".into(),
            name: "Shadowed Catalog".into(),
            kind: "system".into(),
            iface: "tunvless0".into(),
            kernel_iface: Some("tunvless0".into()),
            is_server: false,
            available: true,
            status: "up".into(),
            kernel_link_up: Some(true),
        },
        TunnelSnapshot {
            id: "system:Wireguard1".into(),
            name: "Work WG".into(),
            kind: "system".into(),
            iface: "Wireguard1".into(),
            kernel_iface: Some("nwg1".into()),
            is_server: false,
            available: true,
            status: "up".into(),
            kernel_link_up: Some(true),
        },
        TunnelSnapshot {
            id: "system:Wireguard9".into(),
            name: "Unresolved WG".into(),
            kind: "system".into(),
            iface: "Wireguard9".into(),
            kernel_iface: None,
            is_server: false,
            available: true,
            status: "up".into(),
            kernel_link_up: None,
        },
        TunnelSnapshot {
            id: "Degraded0".into(),
            name: "Broken WG".into(),
            kind: "managed".into(),
            iface: "nwg2".into(),
            kernel_iface: Some("nwg2".into()),
            is_server: false,
            available: false,
            status: "down".into(),
            kernel_link_up: Some(false),
        },
        TunnelSnapshot {
            id: "Wireguard2".into(),
            name: "Inbound Server".into(),
            kind: "wg".into(),
            iface: "nwg9".into(),
            kernel_iface: Some("nwg9".into()),
            is_server: true,
            available: true,
            status: "up".into(),
            kernel_link_up: Some(true),
        },
        TunnelSnapshot {
            id: "wan:ISP".into(),
            name: "ISP WAN".into(),
            kind: "wan".into(),
            iface: "eth3".into(),
            kernel_iface: Some("eth3".into()),
            is_server: false,
            available: true,
            status: "up".into(),
            kernel_link_up: Some(true),
        },
        TunnelSnapshot {
            id: "internal:dns".into(),
            name: "DNS Outbound".into(),
            kind: "dns".into(),
            iface: String::new(),
            kernel_iface: None,
            is_server: false,
            available: true,
            status: "up".into(),
            kernel_link_up: None,
        },
    ]
}

fn base_dual_request() -> WizardDesiredRequest {
    WizardDesiredRequest {
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".into(),
        direct_port: 8443,
        tls_domain: "gateway.icloud.com".into(),
        listen_port: 8085,
        public_domain: "tg.example.test".into(),
        connection_way: "cdn".into(),
        cdn_profile: Some(CdnProfileId::CdnGet),
        carrier_mode: None,
        upstream_device: String::new(),
        keendns_label: String::new(),
        keendns_mode: String::new(),
    }
}

// Case 1: Каталог профилей CDN для Telegram (4 профиля, proxied и recommended).
#[test]
fn p9_case01_cdn_profiles_catalog() {
    let profiles = list_cdn_profiles();
    let ids: Vec<&str> = profiles.iter().map(|p| p.id.as_str()).collect();
    let proxied: Vec<bool> = profiles.iter().map(|p| p.proxied).collect();
    let recommended: Vec<bool> = profiles.iter().map(|p| p.recommended).collect();

    assert_eq!(ids, ["direct", "cdn_get", "cdn_ws", "cdn_full"]);
    assert_eq!(proxied, [false, true, true, true]);
    assert_eq!(recommended, [false, true, false, false]);

    let cdn_get = get_cdn_profile("cdn_get").expect("cdn_get metadata");
    assert_eq!(cdn_get.name, "CDN GET-only (CDN с агрессивным кешированием)");
    assert_eq!(cdn_get.capabilities, &["get_only"]);
    assert!(!cdn_get.description.is_empty());
    assert!(!cdn_get.instructions.is_empty());
    assert!(get_cdn_profile("unknown").is_none());
}

// Case 2: Генерация DNS-записей (A / AAAA / CNAME, proxied vs direct, trim, негативные пустые входы).
#[test]
fn p9_case02_dns_record_generation() {
    let cases = [
        (
            CdnProfileId::CdnGet,
            "  cdn.example.test  ",
            " 203.0.113.10 ",
            "A",
            "cdn.example.test",
            "203.0.113.10",
            true,
            1u32,
            "Проксированная запись через CDN",
        ),
        (
            CdnProfileId::CdnGet,
            "mapped.example.test",
            "::ffff:203.0.113.10",
            "A",
            "mapped.example.test",
            "::ffff:203.0.113.10",
            true,
            1u32,
            "Проксированная запись через CDN",
        ),
        (
            CdnProfileId::Direct,
            "mapped-direct.example.test",
            "::ffff:198.51.100.7",
            "A",
            "mapped-direct.example.test",
            "::ffff:198.51.100.7",
            false,
            1u32,
            "Прямая запись без проксирования CDN (DNS-only)",
        ),
        (
            CdnProfileId::Direct,
            "direct.example.test",
            "2001:db8::10",
            "AAAA",
            "direct.example.test",
            "2001:db8::10",
            false,
            1u32,
            "Прямая запись без проксирования CDN (DNS-only)",
        ),
        (
            CdnProfileId::CdnWs,
            "ws.example.test",
            "origin.example.net",
            "CNAME",
            "ws.example.test",
            "origin.example.net",
            true,
            1u32,
            "Проксированная CNAME запись через CDN",
        ),
        (
            CdnProfileId::Direct,
            "cname.example.test",
            "router.example.net",
            "CNAME",
            "cname.example.test",
            "router.example.net",
            false,
            1u32,
            "Прямая CNAME запись без проксирования CDN (DNS-only)",
        ),
    ];

    for (
        profile,
        domain,
        origin,
        want_type,
        want_name,
        want_content,
        want_proxied,
        want_ttl,
        want_note,
    ) in cases
    {
        let rec = suggest_dns_record(profile, domain, origin).expect("dns suggestion");
        assert_eq!(rec.record_type, want_type);
        assert_eq!(rec.name, want_name);
        assert_eq!(rec.content, want_content);
        assert_eq!(rec.proxied, want_proxied);
        assert_eq!(rec.ttl, want_ttl);
        assert_eq!(rec.note, want_note);
    }

    assert_eq!(
        suggest_dns_record(CdnProfileId::CdnGet, "   ", "203.0.113.10"),
        Err(WizardError::MissingField { field: "domain" })
    );
    assert_eq!(
        suggest_dns_record(CdnProfileId::CdnGet, "cdn.example.test", "   "),
        Err(WizardError::MissingField {
            field: "originTarget"
        })
    );
}

// Case 4: Каталог egress — фильтрация, дедупликация, детерминированная сортировка и сохранение current.
#[test]
fn p9_case04_egress_catalog_sort_filter_and_current() {
    let tunnels = sample_tunnels();
    let opts = list_egress_options(&tunnels, &["nwg1", "mihomo:1099", "deleted-tun"], 1);

    assert_eq!(opts[0].id, "direct");
    assert_eq!(opts[0].kind, EgressOptionKind::Direct);
    assert!(opts[0].available);

    for excluded in [
        "Wireguard2",
        "wan:ISP",
        "internal:dns",
        "system:tunvless0",
        "firc:router",
    ] {
        assert!(
            !opts.iter().any(|o| o.id == excluded),
            "ожидалось исключение {excluded}"
        );
    }

    let idx_p0 = opts
        .iter()
        .position(|o| o.id == "system:Proxy0")
        .expect("Proxy0");
    let idx_p1 = opts
        .iter()
        .position(|o| o.id == "system:Proxy1")
        .expect("Proxy1");
    assert!(idx_p0 < idx_p1);

    let p0 = &opts[idx_p0];
    assert!(!p0.available);
    assert_eq!(p0.state, EgressOptionState::Degraded);
    assert_eq!(p0.iface, "t2s0");

    let p1 = &opts[idx_p1];
    assert!(p1.available);
    assert_eq!(p1.state, EgressOptionState::Available);
    assert_eq!(p1.iface, "t2s1");

    let wg1 = opts
        .iter()
        .find(|o| o.id == "system:Wireguard1")
        .expect("wg1");
    assert!(wg1.available);
    assert!(wg1.current);
    assert_eq!(wg1.iface, "nwg1");

    let wg9 = opts
        .iter()
        .find(|o| o.id == "system:Wireguard9")
        .expect("wg9");
    assert!(!wg9.available);
    assert!(wg9.iface.is_empty());

    let firc = opts
        .iter()
        .find(|o| o.id == "firc:tunvless0")
        .expect("firc");
    assert!(firc.available);
    assert_eq!(firc.iface, "tunvless0");
    assert_eq!(firc.name, "Vless DE");

    let leg = opts.iter().find(|o| o.id == "mihomo:1099").expect("legacy");
    assert!(!leg.available);
    assert!(leg.current);
    assert_eq!(leg.state, EgressOptionState::Unsupported);

    let del = opts.iter().find(|o| o.id == "deleted-tun").expect("deleted");
    assert!(!del.available);
    assert!(del.current);
    assert_eq!(del.state, EgressOptionState::Unavailable);
}

// Case 5: Разрешение egress (алиасы и fail-closed отказы).
#[test]
fn p9_case05_egress_resolution() {
    let tunnels = sample_tunnels();

    assert_eq!(resolve_egress("", &tunnels).expect("empty"), ResolvedEgress::Direct);
    assert_eq!(
        resolve_egress("direct", &tunnels).expect("direct"),
        ResolvedEgress::Direct
    );
    for (input, want) in [
        ("system:Wireguard1", "nwg1"),
        ("Wireguard1", "nwg1"),
        ("nwg1", "nwg1"),
        ("firc:tunvless0", "tunvless0"),
        ("tunvless0", "tunvless0"),
        ("system:Proxy1", "t2s1"),
    ] {
        assert_eq!(
            resolve_egress(input, &tunnels).expect("resolved"),
            ResolvedEgress::Interface(want.to_owned()),
            "input={input}"
        );
    }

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
        resolve_egress("socks", &tunnels),
        Err(EgressError::LegacyEgressRetired { .. })
    ));
    assert!(matches!(
        resolve_egress("system:Proxy0", &tunnels),
        Err(EgressError::InterfaceDown { .. })
    ));
    assert!(matches!(
        resolve_egress("system:Wireguard9", &tunnels),
        Err(EgressError::MissingKernelInterface { .. })
    ));
    assert!(matches!(
        resolve_egress("Degraded0", &tunnels),
        Err(EgressError::TunnelDegraded { .. })
    ));
    assert!(matches!(
        resolve_egress("Wireguard2", &tunnels),
        Err(EgressError::InternalOrServerInterface { .. })
    ));
}

// Case 9: Валидация и нормализация желаемой конфигурации Telegram (соответствует Go BuildDesiredConfig).
#[test]
fn p9_case09_telegram_desired_validation_and_normalization() {
    let tunnels = sample_tunnels();
    let go_policy = PortPolicy::go_reference_reserved();

    // 1. direct_fake_tls валидный
    let direct_req = WizardDesiredRequest {
        scenario: Scenario::DirectFakeTls,
        direct_host: "203.0.113.10".into(),
        direct_port: 0,
        tls_domain: "gateway.icloud.com".into(),
        public_domain: "ignored.example.test".into(),
        upstream_device: "direct".into(),
        ..WizardDesiredRequest::default()
    };
    let direct_cfg = validate_wizard_desired(&direct_req, &go_policy, &tunnels).expect("direct ok");
    assert_eq!(direct_cfg.direct_port, 8443);
    assert!(direct_cfg.public_hostnames.is_empty());
    assert_eq!(direct_cfg.connection_way, "direct");
    assert_eq!(direct_cfg.egress, ResolvedEgress::Direct);
    assert!(direct_cfg.opens_direct_wan);

    // 2. cdn_http валидный (игнорирует DirectPort=443, разрешает Wireguard1 -> nwg1, сохраняет https-lanes)
    let cdn_req = WizardDesiredRequest {
        scenario: Scenario::CdnHttp,
        direct_port: 443,
        listen_port: 0,
        public_domain: "tg1.example.test, tg2.example.test".into(),
        connection_way: "cdn".into(),
        cdn_profile: Some(CdnProfileId::CdnGet),
        carrier_mode: Some(CarrierMode::HttpsLanes),
        upstream_device: "Wireguard1".into(),
        ..WizardDesiredRequest::default()
    };
    let cdn_cfg = validate_wizard_desired(&cdn_req, &go_policy, &tunnels).expect("cdn ok");
    assert_eq!(cdn_cfg.listen_port, 8085);
    assert_eq!(
        cdn_cfg.public_hostnames,
        ["tg1.example.test", "tg2.example.test"]
    );
    assert_eq!(cdn_cfg.carrier_mode, CarrierMode::HttpsLanes);
    assert_eq!(cdn_cfg.egress, ResolvedEgress::Interface("nwg1".into()));
    assert!(cdn_cfg.tls_domain.is_empty());
    assert!(!cdn_cfg.opens_direct_wan);

    // 3. Нормализация carrier_mode (#1443): cdn_ws + https-lanes -> websocket;
    //    connection_way=direct + (None | https-lanes) -> websocket-lanes; явный websocket сохраняется.
    let ws_cfg = validate_wizard_desired(
        &WizardDesiredRequest {
            scenario: Scenario::CdnHttp,
            public_domain: "tg.example.test".into(),
            connection_way: "cdn".into(),
            cdn_profile: Some(CdnProfileId::CdnWs),
            carrier_mode: Some(CarrierMode::HttpsLanes),
            ..WizardDesiredRequest::default()
        },
        &go_policy,
        &tunnels,
    )
    .expect("cdn_ws norm");
    assert_eq!(ws_cfg.carrier_mode, CarrierMode::WebSocket);

    let dir_way_cfg = validate_wizard_desired(
        &WizardDesiredRequest {
            scenario: Scenario::CdnHttp,
            public_domain: "tg.example.test".into(),
            connection_way: "direct".into(),
            cdn_profile: Some(CdnProfileId::Direct),
            carrier_mode: Some(CarrierMode::HttpsLanes),
            ..WizardDesiredRequest::default()
        },
        &go_policy,
        &tunnels,
    )
    .expect("direct way norm");
    assert_eq!(dir_way_cfg.carrier_mode, CarrierMode::WebSocketLanes);

    let dir_default_cfg = validate_wizard_desired(
        &WizardDesiredRequest {
            scenario: Scenario::CdnHttp,
            public_domain: "tg.example.test".into(),
            connection_way: "direct".into(),
            cdn_profile: Some(CdnProfileId::Direct),
            carrier_mode: None,
            ..WizardDesiredRequest::default()
        },
        &go_policy,
        &tunnels,
    )
    .expect("direct default norm");
    assert_eq!(dir_default_cfg.carrier_mode, CarrierMode::WebSocketLanes);

    let dir_explicit_ws = validate_wizard_desired(
        &WizardDesiredRequest {
            scenario: Scenario::CdnHttp,
            public_domain: "tg.example.test".into(),
            connection_way: "direct".into(),
            cdn_profile: Some(CdnProfileId::Direct),
            carrier_mode: Some(CarrierMode::WebSocket),
            ..WizardDesiredRequest::default()
        },
        &go_policy,
        &tunnels,
    )
    .expect("direct explicit websocket");
    assert_eq!(dir_explicit_ws.carrier_mode, CarrierMode::WebSocket);

    // 4. Негативные сценарии
    assert_eq!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::DirectFakeTls,
                direct_host: "203.0.113.10".into(),
                tls_domain: "gateway.icloud.com".into(),
                keendns_label: "mybox".into(),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::KeenDnsForbiddenForDirectOnly)
    );
    assert_eq!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::DirectFakeTls,
                direct_host: "203.0.113.10".into(),
                tls_domain: "gateway.icloud.com".into(),
                keendns_mode: "create".into(),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::KeenDnsForbiddenForDirectOnly)
    );
    assert!(matches!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::DirectFakeTls,
                direct_host: "203.0.113.10".into(),
                tls_domain: "gateway.icloud.com".into(),
                cdn_profile: Some(CdnProfileId::CdnGet),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::IncompatibleCdnProfile { .. })
    ));
    assert!(matches!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::CdnHttp,
                public_domain: "tg.example.test".into(),
                connection_way: "cdn".into(),
                cdn_profile: Some(CdnProfileId::Direct),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::IncompatibleCdnProfile { .. })
    ));
    assert!(matches!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::CdnHttp,
                public_domain: "203.0.113.10".into(),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::Address(_))
    ));
    assert!(matches!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::DirectFakeTls,
                direct_host: "203.0.113.10".into(),
                tls_domain: "1.1.1.1".into(),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::Address(_))
    ));
    assert!(matches!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::Dual,
                direct_host: "203.0.113.10".into(),
                direct_port: 9500,
                listen_port: 9500,
                public_domain: "tg.example.test".into(),
                tls_domain: "gateway.icloud.com".into(),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::Port(PortError::Conflict { port: 9500, .. }))
    ));
    assert!(matches!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::CdnHttp,
                listen_port: 8084,
                public_domain: "tg.example.test".into(),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::Port(PortError::Reserved { port: 8084, .. }))
    ));
    assert!(matches!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::DirectFakeTls,
                direct_host: "203.0.113.10".into(),
                direct_port: 443,
                tls_domain: "gateway.icloud.com".into(),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::Port(PortError::OutOfRange { port: 443 }))
    ));
    assert!(matches!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::DirectFakeTls,
                direct_host: "203.0.113.10".into(),
                direct_port: 2222,
                tls_domain: "gateway.icloud.com".into(),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::Port(PortError::Reserved { port: 2222, .. }))
    ));
    assert_eq!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::CdnHttp,
                public_domain: "tg.example.test".into(),
                upstream_device: "firc:router".into(),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::Egress(EgressError::FircRouterRetired))
    );
    assert!(matches!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::CdnHttp,
                public_domain: "tg.example.test".into(),
                upstream_device: "mihomo:1099".into(),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::Egress(EgressError::LegacyEgressRetired { .. }))
    ));
    assert!(matches!(
        validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::CdnHttp,
                public_domain: "tg.example.test".into(),
                upstream_device: "Degraded0".into(),
                ..WizardDesiredRequest::default()
            },
            &go_policy,
            &tunnels,
        ),
        Err(WizardError::Egress(EgressError::TunnelDegraded { .. }))
    ));
}

// Case 10: Preflight Telegram (PID-изоляция, fail-closed, отсутствие дубля конфликта при невалидном direct_port,
// recovery_required, WAN-проверка и Warning/Blocked для egress).
#[test]
fn p9_case10_telegram_preflight_checks() {
    let tunnels = sample_tunnels();
    let go_policy = PortPolicy::go_reference_reserved();
    let own_pid = 4242u32;

    let active_cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_port: 8443,
        listen_port: 8085,
        backend: "127.0.0.1:2398".into(),
        ..TelegramConfig::default()
    };

    let mut ctx = WizardPreflightContext::new(&active_cfg, own_pid, &go_policy);
    ctx.tunnels = &tunnels;

    let own_owner = vec![PortOwner {
        pid: own_pid,
        comm: "awgm-mod-tg".into(),
    }];

    // 1. Активный own_pid на 8443/8085 -> can_proceed=true, has_warnings=false
    let mut own_probe = InMemoryProbe::default();
    own_probe.set_occupied("0.0.0.0", 8443, own_owner.clone());
    own_probe.set_occupied("127.0.0.1", 8085, own_owner.clone());
    let rep_ok = evaluate_wizard_preflight(&base_dual_request(), &ctx, &own_probe);
    assert!(rep_ok.can_proceed);
    assert!(!rep_ok.has_warnings);
    assert_eq!(rep_ok.overall_status, VerificationStatus::Ok);
    assert_eq!(
        rep_ok
            .checks
            .iter()
            .find(|c| c.id == "port_direct_wan")
            .expect("wan check")
            .status,
        VerificationStatus::Ok
    );

    // 2. own_pid на нетекущем порту 9443 -> Blocked
    let mut moved_probe = InMemoryProbe::default();
    moved_probe.set_occupied("0.0.0.0", 9443, own_owner);
    let mut moved_req = base_dual_request();
    moved_req.direct_port = 9443;
    let rep_moved = evaluate_wizard_preflight(&moved_req, &ctx, &moved_probe);
    assert!(!rep_moved.can_proceed);

    // 3. Чужой PID на 8443 -> Blocked
    let mut foreign_probe = InMemoryProbe::default();
    foreign_probe.set_occupied(
        "0.0.0.0",
        8443,
        vec![PortOwner {
            pid: 99999,
            comm: "other".into(),
        }],
    );
    assert!(!evaluate_wizard_preflight(&base_dual_request(), &ctx, &foreign_probe).can_proceed);

    // 4. Ошибка чтения procfs -> закрытый отказ (Blocked)
    let mut err_probe = InMemoryProbe::default();
    err_probe.set_error("0.0.0.0", 8443, "proc unreadable");
    assert!(!evaluate_wizard_preflight(&base_dual_request(), &ctx, &err_probe).can_proceed);

    // 5. Невалидный direct_port (443, 2222) -> Blocked, port_direct_wan=Warning, без опроса /proc для этого порта
    for bad_port in [443u16, 2222u16] {
        let probe = InMemoryProbe::default();
        let mut req = base_dual_request();
        req.direct_port = bad_port;
        let rep = evaluate_wizard_preflight(&req, &ctx, &probe);
        assert!(!rep.can_proceed);
        assert!(rep.has_warnings);
        assert!(!probe.recorded_calls().iter().any(|(_, p, _)| *p == bad_port));
        assert_eq!(
            rep.checks
                .iter()
                .find(|c| c.id == "port_direct_wan")
                .expect("wan check")
                .status,
            VerificationStatus::Warning
        );
    }

    // 6. Неизвестный egress -> Warning (can_proceed=true, has_warnings=true); деградировавший -> Blocked
    let free_probe = InMemoryProbe::default();
    let mut unk_req = base_dual_request();
    unk_req.upstream_device = "unknown_if0".into();
    let rep_unk = evaluate_wizard_preflight(&unk_req, &ctx, &free_probe);
    assert!(rep_unk.can_proceed);
    assert!(rep_unk.has_warnings);
    assert_eq!(
        rep_unk
            .checks
            .iter()
            .find(|c| c.id == "egress")
            .expect("egress check")
            .status,
        VerificationStatus::Warning
    );

    let mut deg_req = base_dual_request();
    deg_req.upstream_device = "Degraded0".into();
    let rep_deg = evaluate_wizard_preflight(&deg_req, &ctx, &free_probe);
    assert!(!rep_deg.can_proceed);
    assert_eq!(
        rep_deg
            .checks
            .iter()
            .find(|c| c.id == "egress")
            .expect("egress check")
            .status,
        VerificationStatus::Blocked
    );

    // 7. recovery_required -> Blocked
    let mut ctx_rec = ctx.clone();
    ctx_rec.recovery_required = true;
    ctx_rec.recovery_reason = "pending journal";
    assert!(!evaluate_wizard_preflight(&base_dual_request(), &ctx_rec, &free_probe).can_proceed);

    // 8. cdn_http игнорирует DirectPort=443 и допускает облачный KeenDNS в public_domain
    let cdn_req = WizardDesiredRequest {
        scenario: Scenario::CdnHttp,
        direct_port: 443,
        listen_port: 8085,
        public_domain: "tg.myrouter.keenetic.pro".into(),
        connection_way: "cdn".into(),
        cdn_profile: Some(CdnProfileId::CdnGet),
        ..WizardDesiredRequest::default()
    };
    let rep_cdn = evaluate_wizard_preflight(&cdn_req, &ctx, &free_probe);
    assert!(rep_cdn.can_proceed);
    assert!(!rep_cdn.has_warnings);
    assert_eq!(
        evaluate_direct_wan_preflight_check(Scenario::CdnHttp, "", 443, &go_policy).status,
        VerificationStatus::NotApplicable
    );
}

// Case 11: Проверки verify для direct_host, WAN-файрвола и приоритет overall_verification_status.
#[test]
fn p9_case11_telegram_verify_direct_host_and_wan_firewall() {
    // 1. Облачный KeenDNS -> Blocked
    let cloud_kd = KeenDnsPolicyContext {
        state: "supported".into(),
        access_mode: "cloud".into(),
        base_fqdn: "myrouter.keenetic.pro".into(),
        wan_address: "100.64.10.2".into(),
        wan_private: true,
    };
    let cloud_checks = evaluate_direct_host_verify_checks(
        "tg.myrouter.keenetic.pro",
        &["198.51.100.5".parse::<IpAddr>().expect("ip")],
        Some(&cloud_kd),
    );
    assert_eq!(
        overall_verification_status(&cloud_checks),
        VerificationStatus::Blocked
    );
    assert!(cloud_checks.iter().any(|c| {
        c.id == format!("{:?}", AddressFindingCode::CloudKeenDnsForbidden)
            && c.status == VerificationStatus::Blocked
    }));

    // 2. Белый WAN mismatch + AAAA -> Warning (оба предупреждения)
    let white_kd = KeenDnsPolicyContext {
        state: "supported".into(),
        access_mode: "direct".into(),
        base_fqdn: "myrouter.keenetic.pro".into(),
        wan_address: "198.51.100.10".into(),
        wan_private: false,
    };
    let mismatch_addrs = [
        "192.0.2.1".parse::<IpAddr>().expect("v4"),
        "2001:db8::1".parse::<IpAddr>().expect("v6"),
    ];
    let mismatch_checks =
        evaluate_direct_host_verify_checks("tg.example.test", &mismatch_addrs, Some(&white_kd));
    assert_eq!(
        overall_verification_status(&mismatch_checks),
        VerificationStatus::Warning
    );
    assert!(mismatch_checks.iter().any(|c| {
        c.id == format!("{:?}", AddressFindingCode::Ipv6OnIpv4OnlyWanRule)
            && c.status == VerificationStatus::Warning
    }));
    assert!(mismatch_checks.iter().any(|c| {
        c.id == format!("{:?}", AddressFindingCode::DnsWanIpMismatch)
            && c.status == VerificationStatus::Warning
    }));

    // 3. Вторая A-запись совпадает с белым WAN -> пустой список замечаний (Ok)
    let match_addrs = [
        "192.0.2.1".parse::<IpAddr>().expect("v4-a"),
        "198.51.100.10".parse::<IpAddr>().expect("v4-b"),
    ];
    let match_checks =
        evaluate_direct_host_verify_checks("tg.example.test", &match_addrs, Some(&white_kd));
    assert!(match_checks.is_empty());
    assert_eq!(
        overall_verification_status(&match_checks),
        VerificationStatus::Ok
    );

    // 4. Серый WAN: предупреждение GrayWanAddress, но без DnsWanIpMismatch
    let gray_kd = KeenDnsPolicyContext {
        state: "supported".into(),
        access_mode: "direct".into(),
        base_fqdn: String::new(),
        wan_address: "10.1.1.1".into(),
        wan_private: true,
    };
    let gray_checks = evaluate_direct_host_verify_checks(
        "tg.example.test",
        &["192.0.2.1".parse::<IpAddr>().expect("v4")],
        Some(&gray_kd),
    );
    assert!(gray_checks.iter().any(|c| {
        c.id == format!("{:?}", AddressFindingCode::GrayWanAddress)
            && c.status == VerificationStatus::Warning
    }));
    assert!(
        !gray_checks
            .iter()
            .any(|c| c.id == format!("{:?}", AddressFindingCode::DnsWanIpMismatch))
    );

    // 5. Приватный/CGNAT IP-литерал в direct_host -> Warning
    let cgnat_checks = evaluate_direct_host_verify_checks("100.64.10.2", &[], None);
    assert!(cgnat_checks.iter().any(|c| {
        c.id == format!("{:?}", AddressFindingCode::PrivateOrCgnatDirectHost)
            && c.status == VerificationStatus::Warning
    }));

    // 6. Состояния WAN-файрвола на verify
    assert_eq!(
        evaluate_wan_firewall_verify_check("", 8443, DirectWanFirewallState::Closed, "xtables lock")
            .status,
        VerificationStatus::NotApplicable
    );
    assert_eq!(
        evaluate_wan_firewall_verify_check("203.0.113.10", 8443, DirectWanFirewallState::Open, "")
            .status,
        VerificationStatus::Ok
    );
    assert_eq!(
        evaluate_wan_firewall_verify_check(
            "203.0.113.10",
            8443,
            DirectWanFirewallState::NotApplicable,
            ""
        )
        .status,
        VerificationStatus::NotApplicable
    );
    let closed = evaluate_wan_firewall_verify_check(
        "203.0.113.10",
        8443,
        DirectWanFirewallState::Closed,
        "xtables lock",
    );
    assert_eq!(closed.status, VerificationStatus::Warning);
    assert!(closed.message.contains("xtables lock"));

    let unknown = evaluate_wan_firewall_verify_check(
        "203.0.113.10",
        8443,
        DirectWanFirewallState::Unknown,
        "iptables missing",
    );
    assert_eq!(unknown.status, VerificationStatus::Warning);
    assert!(unknown.message.contains("iptables missing"));

    // 7. Приоритет overall_verification_status: Blocked > Warning > Ok (NotApplicable не повышает статус)
    let chk = |status| VerificationCheck {
        id: "x".into(),
        status,
        message: String::new(),
    };
    assert_eq!(
        overall_verification_status(&[
            chk(VerificationStatus::Ok),
            chk(VerificationStatus::NotApplicable),
        ]),
        VerificationStatus::Ok
    );
    assert_eq!(
        overall_verification_status(&[
            chk(VerificationStatus::Ok),
            chk(VerificationStatus::Warning),
            chk(VerificationStatus::NotApplicable),
        ]),
        VerificationStatus::Warning
    );
    assert_eq!(
        overall_verification_status(&[
            chk(VerificationStatus::Warning),
            chk(VerificationStatus::Blocked),
            chk(VerificationStatus::Ok),
        ]),
        VerificationStatus::Blocked
    );
}

// Case 12b: 3.0 защита строгого разбора JSON мастера (лимит 64 KiB, запрет cross-module полей both/disableOtherService).
#[test]
fn p9_case12b_strict_json_body_limit_and_no_cross_module_fields() {
    let oversized = format!(
        "{{\"publicDomain\":\"{}\"}}",
        "a".repeat(MAX_WIZARD_BODY_BYTES + 1)
    );
    assert_eq!(
        WizardDesiredRequest::from_strict_json(&oversized).unwrap_err(),
        WizardError::BodyTooLarge
    );

    for forbidden_json in [
        r#"{"disableOtherService":true}"#,
        r#"{"kind":"both"}"#,
        r#"{"cdnProfile":"gcore"}"#,
        r#"{"scenario":"unknown_mode"}"#,
    ] {
        assert!(
            matches!(
                WizardDesiredRequest::from_strict_json(forbidden_json),
                Err(WizardError::InvalidJson(_))
            ),
            "ожидался отказ строгого JSON для {forbidden_json}"
        );
    }
}

// Case 13: Валидация и нормализация метки KeenDNS 4-го уровня в desired и preflight.
#[test]
fn p9_case13_keendns_label_validation() {
    let policy = PortPolicy::module_internal();
    let tunnels = sample_tunnels();
    let current = TelegramConfig::default();
    let ctx = WizardPreflightContext::new(&current, 4242, &policy);
    let free_probe = InMemoryProbe::default();

    for (raw, want) in [
        ("MyProxy", "myproxy"),
        ("  connect-01  ", "connect-01"),
        ("nas", "nas"),
    ] {
        assert_eq!(validate_keendns_label(raw).expect("valid label"), want);
        let desired = validate_wizard_desired(
            &WizardDesiredRequest {
                scenario: Scenario::CdnHttp,
                public_domain: "tg.example.test".into(),
                keendns_label: raw.into(),
                ..WizardDesiredRequest::default()
            },
            &policy,
            &tunnels,
        )
        .expect("desired ok");
        assert_eq!(desired.keendns_label, want);
    }

    let long_label = "a".repeat(64);
    for bad in [
        "bad.label",
        "-leading",
        "trailing-",
        "bad_under",
        "bad space",
        long_label.as_str(),
    ] {
        assert!(matches!(
            validate_keendns_label(bad),
            Err(WizardError::InvalidKeenDnsLabel { .. })
        ));
        assert!(matches!(
            validate_wizard_desired(
                &WizardDesiredRequest {
                    scenario: Scenario::CdnHttp,
                    public_domain: "tg.example.test".into(),
                    keendns_label: bad.into(),
                    ..WizardDesiredRequest::default()
                },
                &policy,
                &tunnels,
            ),
            Err(WizardError::InvalidKeenDnsLabel { .. })
        ));
        let rep = evaluate_wizard_preflight(
            &WizardDesiredRequest {
                scenario: Scenario::CdnHttp,
                public_domain: "tg.example.test".into(),
                keendns_label: bad.into(),
                ..WizardDesiredRequest::default()
            },
            &ctx,
            &free_probe,
        );
        assert!(!rep.can_proceed);
        assert!(rep.checks.iter().any(|c| {
            c.id == "keendns_label" && c.status == VerificationStatus::Blocked
        }));
    }
}

// Case 14: Локальный план изменений Telegram, одноразовый жизненный цикл плана и отмена до точки невозврата.
#[test]
fn p9_case14_telegram_change_plan_one_shot_and_cancel_before_commit() {
    let policy = PortPolicy::module_internal();
    let tunnels = sample_tunnels();

    // 1. direct_fake_tls с direct_host -> wan_firewall enable tcp/8443
    let direct_desired = validate_wizard_desired(
        &WizardDesiredRequest {
            scenario: Scenario::DirectFakeTls,
            direct_host: "203.0.113.10".into(),
            direct_port: 8443,
            tls_domain: "gateway.icloud.com".into(),
            ..WizardDesiredRequest::default()
        },
        &policy,
        &tunnels,
    )
    .expect("direct desired");
    let direct_plan =
        build_telegram_change_plan(&direct_desired, &TelegramConfig::default(), "fp-tg-1");
    assert_eq!(
        direct_plan.summary,
        "Настройка прокси Telegram (MTProto Fake-TLS)"
    );
    assert!(direct_plan.restart_required);
    assert_eq!(direct_plan.state_fingerprint, "fp-tg-1");
    let fw_en = direct_plan
        .items
        .iter()
        .find(|i| i.target == "wan_firewall")
        .expect("wan_firewall enable");
    assert_eq!(fw_en.action, "enable");
    assert_eq!(fw_en.new_value, "tcp/8443");
    assert_eq!(
        direct_plan
            .items
            .iter()
            .find(|i| i.target == "upstream_egress")
            .expect("egress")
            .new_value,
        "direct"
    );

    // 2. Переход в cdn_http с активного direct WAN (:9443) -> wan_firewall disable tcp/9443
    let active_direct = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".into(),
        direct_port: 9443,
        ..TelegramConfig::default()
    };
    let cdn_desired = validate_wizard_desired(
        &WizardDesiredRequest {
            scenario: Scenario::CdnHttp,
            listen_port: 8085,
            public_domain: "tg.example.test".into(),
            upstream_device: "Wireguard1".into(),
            ..WizardDesiredRequest::default()
        },
        &policy,
        &tunnels,
    )
    .expect("cdn desired");
    let cdn_disable_plan = build_telegram_change_plan(&cdn_desired, &active_direct, "fp-tg-2");
    assert_eq!(
        cdn_disable_plan.summary,
        "Настройка сервера Telegram Web Proxy (Web CDN)"
    );
    let fw_dis = cdn_disable_plan
        .items
        .iter()
        .find(|i| i.target == "wan_firewall")
        .expect("wan_firewall disable");
    assert_eq!(fw_dis.action, "disable");
    assert_eq!(fw_dis.old_value, "tcp/9443");
    assert_eq!(
        cdn_disable_plan
            .items
            .iter()
            .find(|i| i.target == "upstream_egress")
            .expect("egress")
            .new_value,
        "nwg1"
    );

    // 3. Переход в cdn_http без открытого прямого WAN -> нет пункта wan_firewall
    let cdn_clean_plan =
        build_telegram_change_plan(&cdn_desired, &TelegramConfig::default(), "fp-tg-3");
    assert!(
        !cdn_clean_plan
            .items
            .iter()
            .any(|i| i.target == "wan_firewall")
    );

    // 4. Одноразовый жизненный цикл TelegramPlanStore (резерв, владение, освобождение, prune, consume)
    let mut store = TelegramPlanStore::new();
    let t0 = 2_000u64;
    store.save_plan("tg-plan-1", direct_desired, direct_plan, t0, 60);
    store.save_plan("tg-plan-2", cdn_desired.clone(), cdn_clean_plan.clone(), t0, 60);
    store.save_plan("tg-plan-3", cdn_desired, cdn_clean_plan, t0, 60);

    assert_eq!(
        store.mark_consumed("tg-plan-1", "job-1"),
        Err(WizardError::PlanNotReserved)
    );
    let r1 = store.reserve("tg-plan-1", "job-1", t0 + 10).expect("reserve");
    assert_eq!(r1.state, TelegramPlanState::Reserved);
    store
        .reserve("tg-plan-1", "job-1", t0 + 12)
        .expect("idempotent reserve");
    assert_eq!(
        store.reserve("tg-plan-1", "job-2", t0 + 12),
        Err(WizardError::PlanReservedByOther {
            job_id: "job-1".into()
        })
    );
    assert_eq!(
        store.mark_consumed("tg-plan-1", "job-2"),
        Err(WizardError::PlanReservedByOther {
            job_id: "job-1".into()
        })
    );

    // Освобождение резерва только владельцем
    store.reserve("tg-plan-2", "job-r", t0 + 10).expect("reserve p2");
    store.release("tg-plan-2", "job-wrong");
    assert_eq!(
        store.get_plan("tg-plan-2", t0 + 15).expect("p2").state,
        TelegramPlanState::Reserved
    );
    store.release("tg-plan-2", "job-r");
    assert_eq!(
        store.get_plan("tg-plan-2", t0 + 15).expect("p2").state,
        TelegramPlanState::Available
    );

    // После TTL просроченные незарезервированные планы удаляются, зарезервированный tg-plan-1 выживает
    let t_late = t0 + 300;
    assert_eq!(
        store.reserve("tg-plan-3", "job-late", t_late),
        Err(WizardError::PlanExpired)
    );
    store.prune_expired(t_late);
    assert_eq!(
        store.reserve("tg-plan-2", "job-after-prune", t_late),
        Err(WizardError::PlanNotFound)
    );
    let consumed = store
        .mark_consumed("tg-plan-1", "job-1")
        .expect("consume surviving reserved plan");
    assert_eq!(consumed.state, TelegramPlanState::Consumed);
    store
        .mark_consumed("tg-plan-1", "job-1")
        .expect("idempotent consume");
    assert_eq!(
        store.mark_consumed("tg-plan-1", "job-2"),
        Err(WizardError::PlanAlreadyUsed)
    );

    // 5. Отмена до точки невозврата и запрет после Committing (TelegramJobTracker)
    let mut tracker = TelegramJobTracker::new();
    let j0 = 20_000u64;
    tracker.create_job("p9-tg-cancel", j0);
    tracker
        .update_step("p9-tg-cancel", TelegramJobPhase::Applying, 45, "Applying", j0 + 5)
        .expect("update applying");
    tracker
        .cancel_job("p9-tg-cancel", j0 + 10)
        .expect("cancel before commit");
    assert_eq!(
        tracker.status("p9-tg-cancel").expect("st").phase,
        TelegramJobPhase::Cancelling
    );
    // Идемпотентная повторная отмена в Cancelling
    tracker
        .cancel_job("p9-tg-cancel", j0 + 11)
        .expect("idempotent cancel");
    assert!(tracker.is_cancel_requested("p9-tg-cancel"));
    assert!(tracker.finished_notifications().is_empty());

    tracker
        .mark_cancelled("p9-tg-cancel", j0 + 12)
        .expect("mark cancelled");
    assert_eq!(
        tracker.status("p9-tg-cancel").expect("st").phase,
        TelegramJobPhase::Cancelled
    );
    assert_eq!(
        tracker.finished_notifications(),
        &["p9-tg-cancel".to_owned()]
    );
    assert_eq!(
        tracker.cancel_job("p9-tg-cancel", j0 + 13),
        Err(WizardError::CannotCancel {
            phase: TelegramJobPhase::Cancelled
        })
    );

    // Точка невозврата Committing блокирует отмену, выставляет cancel_requested и не шлёт уведомление до финала
    tracker.create_job("p9-tg-commit", j0);
    tracker
        .enter_commit_boundary("p9-tg-commit", j0 + 20)
        .expect("commit boundary");
    assert_eq!(
        tracker.cancel_job("p9-tg-commit", j0 + 21),
        Err(WizardError::CannotCancel {
            phase: TelegramJobPhase::Committing
        })
    );
    assert!(tracker.is_cancel_requested("p9-tg-commit"));
    assert_eq!(tracker.finished_notifications().len(), 1);

    tracker
        .succeed_job("p9-tg-commit", true, j0 + 25)
        .expect("succeed");
    assert_eq!(
        tracker.finished_notifications(),
        &["p9-tg-cancel".to_owned(), "p9-tg-commit".to_owned()]
    );
    // Хранение завершённых заданий: 16 мин — сохраняется, > 1 ч — очищается
    tracker.prune_expired(j0 + 25 + 960);
    assert_eq!(
        tracker.status("p9-tg-commit").expect("retained under 1h").phase,
        TelegramJobPhase::Succeeded
    );
    tracker.prune_expired(j0 + 25 + 3_660);
    assert_eq!(
        tracker.status("p9-tg-commit"),
        Err(WizardError::JobNotFound)
    );
}

// Case 16: Разделение неавторизующего предпросмотра (`evaluate_wizard_preflight`) и
// авторизующего действия (`validate_wizard_desired` / `resolve_egress`) для egress.
#[test]
fn p9_case16_preview_vs_action_egress_fail_closed() {
    let mut tunnels = sample_tunnels();
    // Неоднозначное устройство `nwg5`: два независимых клиентских туннеля с общим интерфейсом.
    tunnels.push(TunnelSnapshot {
        id: "awg-amb-1".into(),
        name: "Ambiguous A".into(),
        kind: "awg".into(),
        iface: "nwg5".into(),
        kernel_iface: Some("nwg5".into()),
        is_server: false,
        available: true,
        status: "running".into(),
        kernel_link_up: Some(true),
    });
    tunnels.push(TunnelSnapshot {
        id: "awg-amb-2".into(),
        name: "Ambiguous B".into(),
        kind: "awg".into(),
        iface: "nwg5".into(),
        kernel_iface: Some("nwg5".into()),
        is_server: false,
        available: true,
        status: "running".into(),
        kernel_link_up: Some(true),
    });
    // Каталожный деградировавший туннель со строкой статуса ровно "unavailable" — обязан блокироваться.
    tunnels.push(TunnelSnapshot {
        id: "awg-unavail".into(),
        name: "Unavailable Tunnel".into(),
        kind: "awg".into(),
        iface: "awg9".into(),
        kernel_iface: Some("awg9".into()),
        is_server: false,
        available: false,
        status: "unavailable".into(),
        kernel_link_up: Some(false),
    });

    let go_policy = PortPolicy::go_reference_reserved();
    let active_cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_port: 8443,
        listen_port: 8085,
        backend: "127.0.0.1:2398".into(),
        upstreams: vec![UpstreamSpec {
            id: "stale-1".into(),
            kind: UpstreamKind::Direct,
            device: "nwg77".into(),
            address: String::new(),
            username: String::new(),
            password: None,
            weight: 1,
            enabled: true,
        }],
        ..TelegramConfig::default()
    };

    let mut ctx = WizardPreflightContext::new(&active_cfg, 4242, &go_policy);
    ctx.tunnels = &tunnels;
    let free_probe = InMemoryProbe::default();

    // 1. Валидное буквальное имя Linux-интерфейса вне каталога (`unknown_if0`, `eth9`):
    //    - предпросмотр (`evaluate_wizard_preflight`) -> Warning (can_proceed=true, has_warnings=true);
    //    - авторизующее действие (`validate_wizard_desired` и `resolve_egress`) -> строгий отказ fail-closed,
    //      без тихого отката к `ResolvedEgress::Direct`.
    for literal_iface in ["unknown_if0", "eth9"] {
        let mut req = base_dual_request();
        req.upstream_device = literal_iface.into();

        let preview = evaluate_wizard_preflight(&req, &ctx, &free_probe);
        assert!(
            preview.can_proceed && preview.has_warnings,
            "literal_iface={literal_iface}: preview={preview:?}"
        );
        assert_eq!(preview.overall_status, VerificationStatus::Warning);
        assert_eq!(
            preview
                .checks
                .iter()
                .find(|c| c.id == "egress")
                .expect("egress check")
                .status,
            VerificationStatus::Warning
        );

        let res = resolve_egress(literal_iface, &tunnels);
        assert_eq!(
            res,
            Err(EgressError::TunnelDegraded {
                iface: literal_iface.into(),
                status: "unavailable".into(),
            }),
            "resolve_egress must fail closed without Direct fallback for {literal_iface}"
        );
        let desired = validate_wizard_desired(&req, &go_policy, &tunnels);
        assert_eq!(
            desired,
            Err(WizardError::Egress(EgressError::TunnelDegraded {
                iface: literal_iface.into(),
                status: "unavailable".into(),
            })),
            "validate_wizard_desired must fail closed for {literal_iface}"
        );
    }

    // 2. Все недопустимые категории обязаны блокироваться (Blocked) и в предпросмотре, и в действии:
    //    - отсутствующие ID туннелей;
    //    - устаревшие алиасы (NDMS CamelCase, нижнерегистровые NDMS, deleted-tun, исчезнувший current nwg77, degraded0);
    //    - некорректные имена устройств (/, пробел, >15 символов, домен, ведущая цифра, 1 символ);
    //    - служебные/локальные/серверные имена (lo, br0, wan:ISP, internal:dns, block, Wireguard2);
    //    - снятые/устаревшие режимы (firc:router, router, mihomo:1099, socks);
    //    - неоднозначное устройство (nwg5 -> status "ambiguous");
    //    - каталожный недоступный туннель со статусом "unavailable" (awg9).
    let blocked_inputs = [
        // missing tunnel IDs
        "system:Wireguard77",
        "firc:missing0",
        "t-7f3k2q",
        // stale aliases
        "Wireguard99",
        "Proxy9",
        "wireguard99",
        "deleted-tun",
        "nwg77",
        "degraded0",
        // invalid device names
        "bad/iface",
        "bad iface",
        "too_long_iface_name",
        "vpn.example.test",
        "0eth",
        "x",
        // internal/unsafe/loopback/LAN/server
        "lo",
        "br0",
        "wan:ISP",
        "internal:dns",
        "block",
        "Wireguard2",
        // retired/legacy
        "firc:router",
        "router",
        "mihomo:1099",
        "socks",
        // ambiguous device & catalog degraded/down/missing-kernel
        "nwg5",
        "awg9",
        "Degraded0",
        "system:Proxy0",
        "system:Wireguard9",
    ];
    for bad in blocked_inputs {
        let mut req = base_dual_request();
        req.upstream_device = bad.into();

        let preview = evaluate_wizard_preflight(&req, &ctx, &free_probe);
        assert!(
            !preview.can_proceed,
            "preview must block {bad:?}, checks={:?}",
            preview.checks
        );
        assert_eq!(
            preview
                .checks
                .iter()
                .find(|c| c.id == "egress")
                .expect("egress check")
                .status,
            VerificationStatus::Blocked,
            "egress check must be Blocked for {bad:?}"
        );
        assert!(
            resolve_egress(bad, &tunnels).is_err(),
            "resolve_egress must reject {bad:?}"
        );
        assert!(
            validate_wizard_desired(&req, &go_policy, &tunnels).is_err(),
            "validate_wizard_desired must reject {bad:?}"
        );
    }

    // Неоднозначный интерфейс явно классифицируется как ambiguous.
    assert_eq!(
        resolve_egress("nwg5", &tunnels),
        Err(EgressError::TunnelDegraded {
            iface: "nwg5".into(),
            status: "ambiguous".into(),
        })
    );

    // 3. Активный однозначный туннель из каталога (`Wireguard1` -> `nwg1`) и `direct`
    //    успешно проходят и предпросмотр (Ok), и авторизующее действие.
    for (input, want) in [
        ("Wireguard1", ResolvedEgress::Interface("nwg1".into())),
        ("direct", ResolvedEgress::Direct),
    ] {
        let mut req = base_dual_request();
        req.upstream_device = input.into();

        let preview = evaluate_wizard_preflight(&req, &ctx, &free_probe);
        assert!(preview.can_proceed && !preview.has_warnings);
        assert_eq!(
            preview
                .checks
                .iter()
                .find(|c| c.id == "egress")
                .expect("egress check")
                .status,
            VerificationStatus::Ok
        );
        let desired = validate_wizard_desired(&req, &go_policy, &tunnels).expect("valid egress");
        assert_eq!(desired.egress, want);
    }
}
