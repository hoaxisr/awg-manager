//! Автономные офлайн-тесты паритета Go/Rust модуля `telegram` (парные кейсы 01–09, 13–14
//! с `internal/tgwebproxy/parity9_tg_test.go` + чисто офлайн-кейсы 10–12 для правок
//! настроек, пользователей, рендера `tproxy` и оркестрации кандидата).
//!
//! Без сетевых вызовов, файлового I/O, сокетов, подпроцессов и RNG — только синтетические входы.

use std::collections::BTreeMap;

use awgm_mod_telegram::*;

const SECRET_A: &str = "00112233445566778899aabbccddeeff";
const SECRET_B: &str = "a1a2a3a4b1b2b3b4c1c2c3c4d1d2d3d4";
const SECRET_OFF: &str = "b1b2b3b4c1c2c3c4d1d2d3d4e1e2e3e4";
const LEGACY_SECRET: &str = "fedcba9876543210fedcba9876543210";
const DUMMY_SECRET: &str = "deadbeefcafebabe1020304050607080";
const SOCKS_PASS: &str = "S0cks-P9tg-Synth-4821";
const NOW_UNIX: i64 = 1_790_000_000;

struct SynthBridgeProvider;

impl BridgeCapabilityProvider for SynthBridgeProvider {
    fn derive_bridge_capability(
        &self,
        host: &str,
        base_path: &str,
        secret: &MtProtoSecret,
    ) -> String {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for part in [host.as_bytes(), b"|", base_path.as_bytes(), b"|", secret.expose_hex().as_bytes()] {
            for &b in part {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        }
        format!("cap{h:016x}")
    }

    fn secret_revision(&self, secret: &MtProtoSecret) -> String {
        let mut h: u64 = 0x8422_2325_cbf2_9ce4;
        for &b in secret.expose_hex().as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{h:016x}")
    }
}

struct SeqEntropy {
    next: u8,
    fail: bool,
}

impl EntropySource for SeqEntropy {
    fn next_secret_bytes(&mut self) -> Result<[u8; 16], String> {
        if self.fail {
            return Err("synthetic rng failure".to_owned());
        }
        let b = self.next;
        self.next = self.next.wrapping_add(1);
        Ok([b; 16])
    }
}

#[derive(Default)]
struct InMemoryRuntime {
    calls: Vec<String>,
    state: RuntimeRunningState,
    artifacts: BTreeMap<String, String>,
    persisted: Option<TelegramConfig>,
    web_validator_calls: usize,
    web_validator_err: Option<String>,
    readiness_err: Option<String>,
}

impl TelegramRuntimeActions for InMemoryRuntime {
    fn capture_running_state(&self) -> RuntimeRunningState {
        self.state
    }

    fn check_egress_device(&mut self, device: &str) -> Result<(), String> {
        self.calls.push(format!("egress.check:{device}"));
        Ok(())
    }

    fn validate_staged_web_artifacts(&mut self, _artifacts: &StagedWebArtifacts) -> Result<(), String> {
        self.web_validator_calls += 1;
        if let Some(err) = &self.web_validator_err {
            return Err(err.clone());
        }
        Ok(())
    }

    fn apply_web_artifacts(&mut self, artifacts: &StagedWebArtifacts) -> Result<(), String> {
        self.calls.push("artifacts.apply".to_owned());
        for ep in &artifacts.endpoints {
            self.artifacts
                .insert(ep.config_file_name.clone(), ep.config_json.clone());
            self.artifacts
                .insert(ep.profiles_file_name.clone(), ep.profiles_json.clone());
        }
        for obsolete in &artifacts.obsolete_file_names {
            self.artifacts.remove(obsolete);
        }
        Ok(())
    }

    fn restore_web_artifacts(&mut self, previous: &StagedWebArtifacts) -> Result<(), String> {
        self.calls.push("artifacts.restore".to_owned());
        self.artifacts.clear();
        for ep in &previous.endpoints {
            self.artifacts
                .insert(ep.config_file_name.clone(), ep.config_json.clone());
            self.artifacts
                .insert(ep.profiles_file_name.clone(), ep.profiles_json.clone());
        }
        Ok(())
    }

    fn clear_web_artifacts(&mut self) -> Result<(), String> {
        self.calls.push("artifacts.clear".to_owned());
        self.artifacts.clear();
        Ok(())
    }

    fn apply_mtg(
        &mut self,
        cfg: &TelegramConfig,
        rendered: &RenderedMtProtoConfig,
    ) -> Result<(), String> {
        self.calls
            .push(format!("mtg.apply:{}", cfg.effective_direct_port()));
        self.state.workers.direct_running = rendered.direct_enabled;
        self.state.workers.raw_running = rendered.raw_enabled;
        Ok(())
    }

    fn stop_mtg(&mut self) -> Result<(), String> {
        self.calls.push("mtg.stop".to_owned());
        self.state.workers.direct_running = false;
        self.state.workers.raw_running = false;
        Ok(())
    }

    fn apply_tproxy(
        &mut self,
        cfg: &TelegramConfig,
        _artifacts: &StagedWebArtifacts,
        restart_required: bool,
    ) -> Result<(), String> {
        self.calls
            .push(format!("tproxy.apply:restart={restart_required}"));
        self.state.workers.web_running = cfg.is_web_enabled();
        Ok(())
    }

    fn stop_tproxy(&mut self) -> Result<(), String> {
        self.calls.push("tproxy.stop".to_owned());
        self.state.workers.web_running = false;
        Ok(())
    }

    fn check_web_readiness(&self, _cfg: &TelegramConfig) -> Result<(), String> {
        if let Some(err) = &self.readiness_err {
            return Err(err.clone());
        }
        Ok(())
    }

    fn start_mux(
        &mut self,
        listen_port: u16,
        _endpoints: &[WebProxyEndpoint],
        _active_secrets: &[MtProtoSecret],
    ) -> Result<(), String> {
        self.calls.push(format!("mux.start:{listen_port}"));
        self.state.mux_running = true;
        self.state.mux_port = Some(listen_port);
        Ok(())
    }

    fn stop_mux(&mut self) -> Result<(), String> {
        self.calls.push("mux.stop".to_owned());
        self.state.mux_running = false;
        self.state.mux_port = None;
        Ok(())
    }

    fn persist_config(&mut self, cfg: &TelegramConfig) -> Result<(), String> {
        self.calls.push("config.persist".to_owned());
        self.persisted = Some(cfg.clone());
        Ok(())
    }

    fn load_last_good_config(&self) -> Result<TelegramConfig, String> {
        self.persisted
            .clone()
            .ok_or_else(|| "no persisted config".to_owned())
    }
}

#[derive(Default)]
struct InMemoryFirewall {
    calls: Vec<(u16, bool)>,
}

impl WanFirewallSync for InMemoryFirewall {
    fn sync_direct_wan(
        &mut self,
        port: u16,
        enabled: bool,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
        self.calls.push((port, enabled));
        if enabled {
            Ok(WanFirewallSyncOutcome::Opened { port })
        } else {
            Ok(WanFirewallSyncOutcome::Closed)
        }
    }
}

fn sec(hex: &str) -> MtProtoSecret {
    MtProtoSecret::normalize(hex).unwrap()
}

fn make_ep(id: &str, host: &str, is_cdn: bool) -> WebProxyEndpoint {
    WebProxyEndpoint {
        id: id.to_owned(),
        hostname: host.to_owned(),
        listen_port: DEFAULT_ENDPOINT_LISTEN_PORT,
        admin_port: DEFAULT_ADMIN_PORT,
        description: String::new(),
        preset: None,
        carrier_mode: None,
        is_cdn,
        enabled: true,
        external_backend: false,
        public_upstream: String::new(),
        base_path: String::new(),
    }
}

fn multi_user_config() -> TelegramConfig {
    TelegramConfig {
        schema: CURRENT_SCHEMA_VERSION,
        enabled: true,
        scenario: Scenario::Dual,
        listen_port: DEFAULT_LISTEN_PORT,
        admin_port: DEFAULT_ADMIN_PORT,
        public_hostname: "cdn.example.test".to_owned(),
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8448,
        secret: Some(sec(SECRET_A)),
        legacy_secret: Some(sec(LEGACY_SECRET)),
        legacy_expires_at: Some("2099-01-01T00:00:00Z".to_owned()),
        backend: DEFAULT_BACKEND.to_owned(),
        carrier_mode: CarrierMode::WebSocket,
        tls_domain: String::new(),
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
                password: Some(SecretString::new(SOCKS_PASS)),
                weight: 2,
                enabled: true,
            },
        ],
        endpoints: vec![
            WebProxyEndpoint {
                id: "ep-cdn".to_owned(),
                hostname: "cdn.example.test".to_owned(),
                listen_port: 8084,
                admin_port: 8086,
                description: "CDN".to_owned(),
                preset: Some(NetworkPreset::CdnStatic),
                carrier_mode: None,
                is_cdn: true,
                enabled: true,
                external_backend: false,
                public_upstream: String::new(),
                base_path: String::new(),
            },
            WebProxyEndpoint {
                id: "ep-direct".to_owned(),
                hostname: "direct.example.test".to_owned(),
                listen_port: 18084,
                admin_port: 18086,
                description: "Direct".to_owned(),
                preset: Some(NetworkPreset::StaticIp),
                carrier_mode: None,
                is_cdn: false,
                enabled: true,
                external_backend: false,
                public_upstream: String::new(),
                base_path: String::new(),
            },
            WebProxyEndpoint {
                id: "ep-off".to_owned(),
                hostname: "off.example.test".to_owned(),
                listen_port: 18087,
                admin_port: 18089,
                description: String::new(),
                preset: None,
                carrier_mode: None,
                is_cdn: false,
                enabled: false,
                external_backend: false,
                public_upstream: String::new(),
                base_path: String::new(),
            },
            WebProxyEndpoint {
                id: "ep-empty".to_owned(),
                hostname: String::new(),
                listen_port: 18090,
                admin_port: 18092,
                description: String::new(),
                preset: None,
                carrier_mode: None,
                is_cdn: false,
                enabled: true,
                external_backend: false,
                public_upstream: String::new(),
                base_path: String::new(),
            },
        ],
        users: vec![
            TelegramUser {
                id: "u-off".to_owned(),
                remark: "Disabled".to_owned(),
                secret: sec(SECRET_OFF),
                enabled: false,
                created_at: "2026-01-01T00:00:00Z".to_owned(),
            },
            TelegramUser {
                id: "u-b".to_owned(),
                remark: "Bob".to_owned(),
                secret: sec(SECRET_B),
                enabled: true,
                created_at: "2026-01-02T00:00:00Z".to_owned(),
            },
            TelegramUser {
                id: "default".to_owned(),
                remark: "Default".to_owned(),
                secret: sec(SECRET_A),
                enabled: true,
                created_at: "2026-01-03T00:00:00Z".to_owned(),
            },
        ],
        ..TelegramConfig::default()
    }
}

fn assert_no_secrets(label: &str, payload: &str) {
    let lower = payload.to_ascii_lowercase();
    for needle in [
        SECRET_A,
        SECRET_B,
        SECRET_OFF,
        LEGACY_SECRET,
        &SOCKS_PASS.to_ascii_lowercase(),
    ] {
        assert!(
            !lower.contains(needle),
            "{label} leaked secret {needle}: {payload}"
        );
    }
}

// Case 01 (парный с Go TestParity9Tg_Case01_SecretNormalizeMaskAndTlsDomain).
#[test]
fn parity9_case01_secret_normalize_mask_and_tls_domain() {
    for (input, want) in [
        (SECRET_A, SECRET_A),
        ("  00112233445566778899AABBCCDDEEFF \t", SECRET_A),
        ("DD00112233445566778899aabbccddeeff", SECRET_A),
        ("ee00112233445566778899aabbccddeeff79612e7275", SECRET_A),
        (
            "  EE00112233445566778899AABBCCDDEEFF7777772E6578616D706C652E636F6D  ",
            SECRET_A,
        ),
    ] {
        let got = MtProtoSecret::normalize(input).unwrap();
        assert_eq!(got.expose_hex(), want, "input={input:?}");
    }

    for bad in [
        "",
        "   ",
        "00112233",
        "00112233445566778899aabbccddeef",
        "00112233445566778899aabbccddeeff0",
        "aa00112233445566778899aabbccddeeff",
        "ee00112233445566778899aabbccddeeff",
        "ee00112233445566778899aabbccddeeff796",
        "dd00112233445566778899aabbccddeeff00",
        "gggggggggggggggggggggggggggggggg",
    ] {
        let err = MtProtoSecret::normalize(bad).unwrap_err();
        assert!(
            !err.to_string().to_ascii_lowercase().contains(SECRET_A),
            "error leaked secret for {bad:?}: {err}"
        );
    }

    for (input, want) in [
        ("", ""),
        ("1", "********"),
        ("12345678", "********"),
        ("123456789", "********6789"),
        (SECRET_A, "********eeff"),
    ] {
        assert_eq!(mask_secret(input), want, "mask({input:?})");
    }

    assert_eq!(effective_tls_domain(""), "ya.ru");
    assert_eq!(effective_tls_domain("   "), "ya.ru");
    assert_eq!(effective_tls_domain("  CDN.Example.TEST "), "cdn.example.test");

    let s = sec(SECRET_A);
    assert_eq!(
        s.fake_tls_client_secret(""),
        format!("ee{SECRET_A}79612e7275")
    );
    assert_eq!(
        s.fake_tls_client_secret("  CDN.Example.TEST "),
        format!("ee{SECRET_A}63646e2e6578616d706c652e74657374")
    );
    assert!(!format!("{s:?}").contains(SECRET_A));
}

// Case 02 (парный с Go TestParity9Tg_Case02_PresetsKeenDnsAndInference).
#[test]
fn parity9_case02_presets_keendns_and_inference() {
    for (host, want) in [
        ("box.netcraze.club", true),
        ("HOME.KEENETIC.PRO", true),
        ("sub.my.keenetic.link", true),
        ("a.keenetic.name", true),
        ("proxy.example.com", false),
        ("keenetic.pro", false),
        ("", false),
        ("203.0.113.10", false),
    ] {
        assert_eq!(is_keendns_cloud_hostname(host), want, "host={host:?}");
    }

    for (id, is_cdn, carrier, batch, pending, streams, idle, grace, long_poll) in [
        (
            "cdn_keendns",
            true,
            CarrierMode::HttpsLanes,
            2 * 1024 * 1024,
            32 * 1024 * 1024,
            128,
            "300s",
            "120s",
            "25s",
        ),
        (
            "cdn_static",
            true,
            CarrierMode::HttpsLanes,
            512 * 1024,
            64 * 1024 * 1024,
            256,
            "300s",
            "120s",
            "20s",
        ),
        (
            "keendns",
            false,
            CarrierMode::WebSocketLanes,
            256 * 1024,
            32 * 1024 * 1024,
            128,
            "180s",
            "120s",
            "25s",
        ),
        (
            "static_ip",
            false,
            CarrierMode::WebSocketLanes,
            2 * 1024 * 1024,
            64 * 1024 * 1024,
            256,
            "300s",
            "90s",
            "25s",
        ),
    ] {
        let preset = NetworkPreset::parse(id).unwrap();
        let spec = resolve_preset_spec(preset);
        assert_eq!(spec.is_cdn, is_cdn);
        assert_eq!(spec.carrier_mode, carrier);
        assert_eq!(spec.carrier_batch_bytes, batch);
        assert_eq!(spec.max_pending_per_session, pending);
        assert_eq!(spec.max_streams_per_session, streams);
        assert_eq!(spec.idle_timeout, idle);
        assert_eq!(spec.reconnect_grace, grace);
        assert_eq!(spec.long_poll_timeout, long_poll);
    }

    // Q8: cdn_file_https и неизвестные имена отклоняются.
    for bad in ["", "unknown_preset", "cdn_file_https"] {
        assert!(matches!(
            NetworkPreset::parse(bad),
            Err(ConfigError::UnsupportedPreset { .. })
        ));
    }

    let base = TelegramConfig::default();
    let mut ep_explicit = make_ep("ep-1", "home.keenetic.pro", false);
    ep_explicit.preset = Some(NetworkPreset::CdnStatic);
    assert_eq!(
        infer_endpoint_preset(
            &ep_explicit,
            &TelegramConfig {
                network_preset: Some(NetworkPreset::KeenDns),
                ..TelegramConfig::default()
            }
        ),
        NetworkPreset::CdnStatic
    );

    let cfg_keen = TelegramConfig {
        network_preset: Some(NetworkPreset::CdnKeenDns),
        ..TelegramConfig::default()
    };
    assert_eq!(
        infer_endpoint_preset(&make_ep("ep-1", "edge.example.com", true), &cfg_keen),
        NetworkPreset::CdnKeenDns
    );
    assert_eq!(
        infer_endpoint_preset(&make_ep("ep-1", "edge.example.com", false), &cfg_keen),
        NetworkPreset::KeenDns
    );

    let cfg_static = TelegramConfig {
        network_preset: Some(NetworkPreset::StaticIp),
        ..TelegramConfig::default()
    };
    assert_eq!(
        infer_endpoint_preset(&make_ep("ep-1", "home.keenetic.pro", true), &cfg_static),
        NetworkPreset::CdnStatic
    );
    assert_eq!(
        infer_endpoint_preset(&make_ep("ep-1", "home.keenetic.pro", false), &cfg_static),
        NetworkPreset::StaticIp
    );

    assert_eq!(
        infer_endpoint_preset(&make_ep("ep-1", "home.keenetic.pro", true), &base),
        NetworkPreset::CdnKeenDns
    );
    assert_eq!(
        infer_endpoint_preset(&make_ep("ep-1", "home.keenetic.pro", false), &base),
        NetworkPreset::KeenDns
    );
    assert_eq!(
        infer_endpoint_preset(
            &make_ep("ep-1", "proxy.example.com", true),
            &TelegramConfig {
                direct_host: "r.keenetic.pro".to_owned(),
                ..TelegramConfig::default()
            }
        ),
        NetworkPreset::CdnKeenDns
    );
    assert_eq!(
        infer_endpoint_preset(
            &make_ep("ep-1", "proxy.example.com", true),
            &TelegramConfig {
                endpoints: vec![make_ep("ep-2", "box.netcraze.club", false)],
                ..TelegramConfig::default()
            }
        ),
        NetworkPreset::CdnKeenDns
    );
    assert_eq!(
        infer_endpoint_preset(&make_ep("ep-1", "proxy.example.com", true), &base),
        NetworkPreset::CdnStatic
    );
    assert_eq!(
        infer_endpoint_preset(&make_ep("ep-1", "proxy.example.com", false), &base),
        NetworkPreset::StaticIp
    );

    let mut ep_carrier = make_ep("ep-1", "proxy.example.com", true);
    ep_carrier.preset = Some(NetworkPreset::CdnStatic);
    ep_carrier.carrier_mode = Some(CarrierMode::WebSocket);
    assert_eq!(
        effective_endpoint_carrier_mode(&ep_carrier, &base),
        CarrierMode::WebSocket
    );
    ep_carrier.carrier_mode = None;
    assert_eq!(
        effective_endpoint_carrier_mode(&ep_carrier, &base),
        CarrierMode::HttpsLanes
    );

    let ep_no_preset = make_ep("ep-1", "proxy.example.com", false);
    assert_eq!(
        effective_endpoint_carrier_mode(
            &ep_no_preset,
            &TelegramConfig {
                network_preset: Some(NetworkPreset::StaticIp),
                carrier_mode: CarrierMode::Https,
                ..TelegramConfig::default()
            }
        ),
        CarrierMode::WebSocketLanes
    );
    assert_eq!(
        effective_endpoint_carrier_mode(
            &ep_no_preset,
            &TelegramConfig {
                carrier_mode: CarrierMode::Https,
                ..TelegramConfig::default()
            }
        ),
        CarrierMode::Https
    );
}

// Case 03 (парный с Go TestParity9Tg_Case03_RamCapsAndProfilesRender).
#[test]
fn parity9_case03_ram_caps_and_profiles_render() {
    let initial = RenderedLimitsOverride {
        carrier_batch_bytes: Some(2 * 1024 * 1024),
        max_pending_per_session: Some(32 * 1024 * 1024),
        max_streams_per_session: Some(128),
        max_pending_global: None,
        max_sessions_global: None,
    };

    for low_ram in [128u32, 350] {
        let capped = constrain_tproxy_limits_for_ram_mb(initial.clone(), low_ram);
        assert_eq!(capped.carrier_batch_bytes, Some(512 * 1024));
        assert_eq!(capped.max_pending_per_session, Some(4 * 1024 * 1024));
        assert_eq!(capped.max_streams_per_session, Some(64));
        assert_eq!(capped.max_pending_global, Some(16 * 1024 * 1024));
        assert_eq!(capped.max_sessions_global, Some(16));
    }

    let already_small = constrain_tproxy_limits_for_ram_mb(
        RenderedLimitsOverride {
            carrier_batch_bytes: Some(256 * 1024),
            max_pending_per_session: Some(8 * 1024 * 1024),
            max_streams_per_session: Some(32),
            max_pending_global: None,
            max_sessions_global: None,
        },
        256,
    );
    assert_eq!(already_small.carrier_batch_bytes, Some(256 * 1024));
    assert_eq!(already_small.max_pending_per_session, Some(4 * 1024 * 1024));
    assert_eq!(already_small.max_streams_per_session, Some(32));
    assert_eq!(already_small.max_pending_global, Some(16 * 1024 * 1024));
    assert_eq!(already_small.max_sessions_global, Some(16));

    for high_ram in [0u32, 351, 512] {
        let uncapped = constrain_tproxy_limits_for_ram_mb(initial.clone(), high_ram);
        assert_eq!(uncapped.carrier_batch_bytes, Some(2 * 1024 * 1024));
        assert_eq!(uncapped.max_pending_per_session, Some(32 * 1024 * 1024));
        assert_eq!(uncapped.max_streams_per_session, Some(128));
        assert_eq!(uncapped.max_pending_global, None);
        assert_eq!(uncapped.max_sessions_global, None);
    }

    let cfg = multi_user_config();
    let dummy = sec(DUMMY_SECRET);
    let raw_json = render_endpoint_profiles_json(&cfg.endpoints[0], &cfg, &dummy, NOW_UNIX).unwrap();
    let val: serde_json::Value = serde_json::from_str(&raw_json).unwrap();
    let profiles = val["profiles"].as_array().unwrap();
    assert_eq!(profiles.len(), 3);
    assert_eq!(profiles[0]["name"], "default");
    assert_eq!(profiles[0]["secret"], SECRET_B);
    assert_eq!(profiles[0]["backend"], DEFAULT_BACKEND);
    assert_eq!(profiles[0]["carrier_mode"], "https-lanes");
    assert_eq!(profiles[1]["name"], "user_3");
    assert_eq!(profiles[1]["secret"], SECRET_A);
    assert_eq!(profiles[2]["name"], "legacy");
    assert_eq!(profiles[2]["secret"], LEGACY_SECRET);
    assert!(!raw_json.contains(SECRET_OFF));
}

// Case 04 (парный с Go TestParity9Tg_Case04_ScenariosDirectWanAndPorts).
#[test]
fn parity9_case04_scenarios_direct_wan_and_ports() {
    for (enabled, scenario, direct_host, want_direct, want_raw, want_web, want_wan) in [
        (true, Scenario::Dual, "203.0.113.10", true, true, true, true),
        (true, Scenario::Dual, "   ", true, true, true, false),
        (true, Scenario::DirectFakeTls, "203.0.113.10", true, false, false, true),
        (true, Scenario::CdnHttp, "203.0.113.10", false, true, true, false),
        (false, Scenario::Dual, "203.0.113.10", false, false, false, false),
    ] {
        let cfg = TelegramConfig {
            enabled,
            scenario,
            direct_host: direct_host.to_owned(),
            ..TelegramConfig::default()
        };
        assert_eq!(cfg.is_direct_enabled(), want_direct);
        assert_eq!(cfg.is_raw_enabled(), want_raw);
        assert_eq!(cfg.is_web_enabled(), want_web);
        assert_eq!(cfg.opens_direct_wan(), want_wan);
        assert_eq!(PublicConfig::from_config(&cfg).opens_direct_wan(), want_wan);
    }

    let off_dual = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        ..TelegramConfig::default()
    };
    let on_dual = TelegramConfig {
        enabled: true,
        ..off_dual.clone()
    };
    let on_no_host = TelegramConfig {
        direct_host: String::new(),
        ..on_dual.clone()
    };
    let on_port_9443 = TelegramConfig {
        direct_port: 9443,
        ..on_dual.clone()
    };
    let on_cdn = TelegramConfig {
        scenario: Scenario::CdnHttp,
        ..on_dual.clone()
    };

    assert!(opens_direct_wan_anew(&off_dual, &on_dual));
    assert!(opens_direct_wan_anew(&on_no_host, &on_dual));
    assert!(opens_direct_wan_anew(&on_dual, &on_port_9443));
    assert!(!opens_direct_wan_anew(&on_dual, &on_dual));
    assert!(!opens_direct_wan_anew(&on_dual, &off_dual));
    assert!(!opens_direct_wan_anew(&on_dual, &on_no_host));
    assert!(!opens_direct_wan_anew(&on_dual, &on_cdn));

    let go_policy = PortPolicy::go_reference_reserved();
    for (port, want_ok) in [
        (0u16, false),
        (80, false),
        (443, false),
        (1023, false),
        (1024, true),
        (1099, false),
        (2222, false),
        (2398, false),
        (3553, false),
        (8084, false),
        (8085, false),
        (8086, false),
        (8443, true),
        (9007, false),
        (9008, false),
        (9009, false),
        (9443, true),
        (51820, false),
        (65535, true),
    ] {
        assert_eq!(
            validate_direct_port(port, &go_policy).is_ok(),
            want_ok,
            "port={port}"
        );
    }

    let stored_bad = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 443,
        ..TelegramConfig::default()
    };
    let start_bad = TelegramConfig {
        enabled: true,
        ..stored_bad.clone()
    };
    assert!(matches!(
        validate_direct_port_transition(&stored_bad, &start_bad, &go_policy),
        Err(PortError::StoredInvalidDirectPort { .. })
    ));

    let change_reserved = TelegramConfig {
        direct_port: 8085,
        ..on_dual.clone()
    };
    assert!(matches!(
        validate_direct_port_transition(&on_dual, &change_reserved, &go_policy),
        Err(PortError::Reserved { port: 8085, .. })
    ));

    let running_bad_no_host = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_host: String::new(),
        direct_port: 443,
        ..TelegramConfig::default()
    };
    let add_host_on_bad = TelegramConfig {
        direct_host: "203.0.113.10".to_owned(),
        ..running_bad_no_host.clone()
    };
    assert!(matches!(
        validate_direct_port_transition(&running_bad_no_host, &add_host_on_bad, &go_policy),
        Err(PortError::StoredInvalidDirectPort { .. })
    ));

    let stop_bad = TelegramConfig {
        enabled: false,
        ..running_bad_no_host.clone()
    };
    assert!(validate_direct_port_transition(&running_bad_no_host, &stop_bad, &go_policy).is_ok());

    let cdn_start_bad = TelegramConfig {
        enabled: true,
        scenario: Scenario::CdnHttp,
        ..stored_bad.clone()
    };
    assert!(validate_direct_port_transition(&stored_bad, &cdn_start_bad, &go_policy).is_ok());

    let edit_tls_on_bad = TelegramConfig {
        tls_domain: "example.org".to_owned(),
        ..running_bad_no_host.clone()
    };
    assert!(
        validate_direct_port_transition(&running_bad_no_host, &edit_tls_on_bad, &go_policy).is_ok()
    );
}

// Case 05 (парный с Go TestParity9Tg_Case05_LoopbackUpstreamsAndPortCollisions).
#[test]
fn parity9_case05_loopback_upstreams_and_port_collisions() {
    for (raw, port) in [
        ("http://127.0.0.1:3000", 3000u16),
        ("  http://127.0.0.2:8090  ", 8090),
        ("http://[::1]:3001", 3001),
    ] {
        assert_eq!(parse_loopback_http_upstream(raw).unwrap().port(), port);
    }

    for bad in [
        "",
        "https://127.0.0.1:3000",
        "http://localhost:3000",
        "http://192.0.2.1:3000",
        "http://127.0.0.1",
        "http://127.0.0.1:0",
        "http://127.0.0.1:3000/",
        "http://127.0.0.1:3000/cover",
        "http://127.0.0.1:3000?x=1",
        "http://127.0.0.1:3000#frag",
        "http://user:pass@127.0.0.1:3000",
    ] {
        assert!(parse_loopback_http_upstream(bad).is_err(), "bad={bad:?}");
    }

    let disabled_collide = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        listen_port: 8085,
        direct_port: 8085,
        ..TelegramConfig::default()
    };
    assert!(validate_ports_and_upstreams(&disabled_collide).is_ok());

    let mut ep_ext = make_ep("ep-ext", "ext.example.test", false);
    ep_ext.listen_port = 9100;
    ep_ext.external_backend = true;
    let mut ep_off = make_ep("ep-off", "off.example.test", false);
    ep_off.enabled = false;
    let mut ep2 = make_ep("ep-2", "b.example.test", false);
    ep2.listen_port = 18084;
    ep2.admin_port = 18086;

    let valid_dual = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        listen_port: 8085,
        direct_port: 8443,
        cover_upstream: "http://127.0.0.1:3000".to_owned(),
        endpoints: vec![make_ep("ep-1", "a.example.test", false), ep2, ep_ext, ep_off],
        ..TelegramConfig::default()
    };
    assert!(validate_ports_and_upstreams(&valid_dual).is_ok());

    let valid_none = TelegramConfig {
        cover_upstream: "none".to_owned(),
        ..valid_dual
    };
    assert!(validate_ports_and_upstreams(&valid_none).is_ok());

    let direct_only_no_web = TelegramConfig {
        enabled: true,
        scenario: Scenario::DirectFakeTls,
        listen_port: 8085,
        direct_port: 8085,
        ..TelegramConfig::default()
    };
    assert!(validate_ports_and_upstreams(&direct_only_no_web).is_ok());

    let mut ext_self = make_ep("ep-ext", "ext.example.test", false);
    ext_self.listen_port = 8085;
    ext_self.external_backend = true;

    let mut ep2_collide_listen = make_ep("ep-2", "b.example.test", false);
    ep2_collide_listen.listen_port = 8084;
    ep2_collide_listen.admin_port = 18086;

    let mut ep2_collide_admin = make_ep("ep-2", "b.example.test", false);
    ep2_collide_admin.listen_port = 18084;
    ep2_collide_admin.admin_port = 8086;

    for (name, cfg) in [
        (
            "direct_collides_mux",
            TelegramConfig {
                enabled: true,
                scenario: Scenario::Dual,
                listen_port: 8085,
                direct_port: 8085,
                ..TelegramConfig::default()
            },
        ),
        (
            "direct_collides_raw",
            TelegramConfig {
                enabled: true,
                scenario: Scenario::Dual,
                listen_port: 8085,
                direct_port: DEFAULT_RAW_PORT,
                ..TelegramConfig::default()
            },
        ),
        (
            "endpoints_collide_listen",
            TelegramConfig {
                enabled: true,
                scenario: Scenario::CdnHttp,
                listen_port: 8085,
                endpoints: vec![make_ep("ep-1", "a.example.test", false), ep2_collide_listen],
                ..TelegramConfig::default()
            },
        ),
        (
            "endpoints_collide_admin",
            TelegramConfig {
                enabled: true,
                scenario: Scenario::CdnHttp,
                listen_port: 8085,
                endpoints: vec![make_ep("ep-1", "a.example.test", false), ep2_collide_admin],
                ..TelegramConfig::default()
            },
        ),
        (
            "external_backend_self_loop",
            TelegramConfig {
                enabled: true,
                scenario: Scenario::CdnHttp,
                listen_port: 8085,
                endpoints: vec![ext_self],
                ..TelegramConfig::default()
            },
        ),
        (
            "cover_loops_mux",
            TelegramConfig {
                enabled: true,
                scenario: Scenario::CdnHttp,
                listen_port: 8085,
                cover_upstream: "http://127.0.0.1:8085".to_owned(),
                endpoints: vec![make_ep("ep-1", "a.example.test", false)],
                ..TelegramConfig::default()
            },
        ),
        (
            "cover_loops_ep_listen",
            TelegramConfig {
                enabled: true,
                scenario: Scenario::CdnHttp,
                listen_port: 8085,
                cover_upstream: "http://127.0.0.1:8084".to_owned(),
                endpoints: vec![make_ep("ep-1", "a.example.test", false)],
                ..TelegramConfig::default()
            },
        ),
        (
            "cover_conflicts_direct",
            TelegramConfig {
                enabled: true,
                scenario: Scenario::Dual,
                listen_port: 8085,
                direct_port: 8443,
                cover_upstream: "http://127.0.0.1:8443".to_owned(),
                endpoints: vec![make_ep("ep-1", "a.example.test", false)],
                ..TelegramConfig::default()
            },
        ),
        (
            "cover_invalid_localhost",
            TelegramConfig {
                enabled: true,
                scenario: Scenario::CdnHttp,
                listen_port: 8085,
                cover_upstream: "http://localhost:3000".to_owned(),
                endpoints: vec![make_ep("ep-1", "a.example.test", false)],
                ..TelegramConfig::default()
            },
        ),
    ] {
        assert!(validate_ports_and_upstreams(&cfg).is_err(), "case={name}");
    }
}

// Case 06 (парный с Go TestParity9Tg_Case06_UpstreamsPasswordPreservationAndEgressGate).
#[test]
fn parity9_case06_upstreams_password_preservation_and_egress_gate() {
    let norm = normalize_upstreams(&[
        UpstreamSpec {
            id: String::new(),
            kind: UpstreamKind::Direct,
            device: " direct ".to_owned(),
            address: String::new(),
            username: String::new(),
            password: None,
            weight: 0,
            enabled: true,
        },
        UpstreamSpec {
            id: "  up-s ".to_owned(),
            kind: UpstreamKind::Socks5,
            device: String::new(),
            address: " 10.0.0.2:1080 ".to_owned(),
            username: " tguser ".to_owned(),
            password: Some(SecretString::new(SOCKS_PASS)),
            weight: 3,
            enabled: true,
        },
    ]);
    assert_eq!(norm.len(), 2);
    assert_eq!(norm[0].id, "up-1");
    assert_eq!(norm[0].device, "");
    assert_eq!(norm[0].weight, 1);
    assert_eq!(norm[1].id, "up-s");
    assert_eq!(norm[1].address, "10.0.0.2:1080");
    assert_eq!(norm[1].username, "tguser");
    assert_eq!(norm[1].weight, 3);

    assert!(validate_upstreams(&[]).is_ok());
    assert!(
        validate_upstreams(&[
            UpstreamSpec {
                id: "u1".to_owned(),
                kind: UpstreamKind::Direct,
                device: "opkgtun3".to_owned(),
                address: String::new(),
                username: String::new(),
                password: None,
                weight: 1,
                enabled: true,
            },
            UpstreamSpec {
                id: "u2".to_owned(),
                kind: UpstreamKind::Socks5,
                device: String::new(),
                address: "[::1]:1080".to_owned(),
                username: String::new(),
                password: None,
                weight: 2,
                enabled: true,
            },
            UpstreamSpec {
                id: "u3".to_owned(),
                kind: UpstreamKind::Socks5,
                device: String::new(),
                address: "proxy.local:1080".to_owned(),
                username: String::new(),
                password: None,
                weight: 65_535,
                enabled: false,
            },
        ])
        .is_ok()
    );

    let base_direct = UpstreamSpec {
        id: "u1".to_owned(),
        kind: UpstreamKind::Direct,
        device: String::new(),
        address: String::new(),
        username: String::new(),
        password: None,
        weight: 1,
        enabled: true,
    };
    let base_socks = UpstreamSpec {
        kind: UpstreamKind::Socks5,
        ..base_direct.clone()
    };

    for (name, spec) in [
        (
            "all_disabled",
            UpstreamSpec {
                enabled: false,
                ..base_direct.clone()
            },
        ),
        (
            "weight_overflow",
            UpstreamSpec {
                weight: 65_536,
                ..base_direct.clone()
            },
        ),
        (
            "device_slash",
            UpstreamSpec {
                device: "eth/0".to_owned(),
                ..base_direct.clone()
            },
        ),
        (
            "device_space",
            UpstreamSpec {
                device: "eth 0".to_owned(),
                ..base_direct.clone()
            },
        ),
        (
            "device_too_long",
            UpstreamSpec {
                device: "a".repeat(33),
                ..base_direct
            },
        ),
        (
            "socks_no_port",
            UpstreamSpec {
                address: "10.0.0.2".to_owned(),
                ..base_socks.clone()
            },
        ),
        (
            "socks_port_zero",
            UpstreamSpec {
                address: "10.0.0.2:0".to_owned(),
                ..base_socks.clone()
            },
        ),
        (
            "socks_port_overflow",
            UpstreamSpec {
                address: "10.0.0.2:70000".to_owned(),
                ..base_socks.clone()
            },
        ),
        (
            "socks_empty_host",
            UpstreamSpec {
                address: ":1080".to_owned(),
                ..base_socks
            },
        ),
    ] {
        assert!(validate_upstreams(&[spec]).is_err(), "case={name}");
    }

    assert_eq!(
        TelegramConfig {
            upstream_device: "direct".to_owned(),
            ..TelegramConfig::default()
        }
        .primary_upstream_device(),
        "direct"
    );
    assert_eq!(
        TelegramConfig {
            upstream_device: "opkgtun3".to_owned(),
            ..TelegramConfig::default()
        }
        .primary_upstream_device(),
        "opkgtun3"
    );
    assert_eq!(
        TelegramConfig {
            upstreams: vec![UpstreamSpec {
                id: "s".to_owned(),
                kind: UpstreamKind::Socks5,
                device: String::new(),
                address: "10.0.0.2:1080".to_owned(),
                username: String::new(),
                password: None,
                weight: 1,
                enabled: true,
            }],
            ..TelegramConfig::default()
        }
        .primary_upstream_device(),
        ""
    );

    let stored = vec![UpstreamSpec {
        id: "up-socks".to_owned(),
        kind: UpstreamKind::Socks5,
        device: String::new(),
        address: "10.0.0.2:1080".to_owned(),
        username: "tguser".to_owned(),
        password: Some(SecretString::new(SOCKS_PASS)),
        weight: 1,
        enabled: true,
    }];
    let same = preserve_upstream_passwords(
        vec![UpstreamSpec {
            password: None,
            weight: 4,
            ..stored[0].clone()
        }],
        &stored,
    );
    assert_eq!(same[0].password.as_ref().map(SecretString::expose), Some(SOCKS_PASS));
    assert_eq!(same[0].weight, 4);

    let diff_addr = preserve_upstream_passwords(
        vec![UpstreamSpec {
            password: None,
            address: "203.0.113.9:1080".to_owned(),
            ..stored[0].clone()
        }],
        &stored,
    );
    assert!(diff_addr[0].password.is_none());

    let diff_user = preserve_upstream_passwords(
        vec![UpstreamSpec {
            password: None,
            username: "other".to_owned(),
            ..stored[0].clone()
        }],
        &stored,
    );
    assert!(diff_user[0].password.is_none());

    let diff_id = preserve_upstream_passwords(
        vec![UpstreamSpec {
            password: None,
            id: "up-other".to_owned(),
            ..stored[0].clone()
        }],
        &stored,
    );
    assert!(diff_id[0].password.is_none());

    let explicit = preserve_upstream_passwords(
        vec![UpstreamSpec {
            password: Some(SecretString::new("new-synth-pass")),
            ..stored[0].clone()
        }],
        &stored,
    );
    assert_eq!(
        explicit[0].password.as_ref().map(SecretString::expose),
        Some("new-synth-pass")
    );

    let pub_ups: Vec<PublicUpstreamSpec> = stored.iter().map(UpstreamSpec::to_public).collect();
    assert_eq!(pub_ups.len(), 1);
    assert!(pub_ups[0].password_set);
    let pub_raw = serde_json::to_string(&pub_ups).unwrap();
    assert_no_secrets("PublicUpstreamSpec JSON", &pub_raw);
    assert!(!pub_raw.contains("\"password\""));

    let up_nwg0 = TelegramConfig {
        upstream_device: "nwg0".to_owned(),
        ..TelegramConfig::default()
    }
    .effective_upstreams();
    let up_nwg1 = TelegramConfig {
        upstream_device: "nwg1".to_owned(),
        ..TelegramConfig::default()
    }
    .effective_upstreams();
    assert!(should_validate_egress_on_transition(false, true, &up_nwg0, &up_nwg0));
    assert!(!should_validate_egress_on_transition(true, true, &up_nwg0, &up_nwg0));
    assert!(should_validate_egress_on_transition(true, true, &up_nwg0, &up_nwg1));
    assert!(!should_validate_egress_on_transition(true, false, &up_nwg0, &up_nwg0));
}

// Case 07 (парный с Go TestParity9Tg_Case07_PublicViewsIsolationAndLinkableEndpoints).
#[test]
fn parity9_case07_public_views_isolation_and_linkable_endpoints() {
    let cfg = multi_user_config();
    let mut copied = cfg.snapshot_copy();
    copied.endpoints[0].hostname = "mutated.example.test".to_owned();
    copied.users[0].remark = "Mutated".to_owned();
    copied.upstreams[0].weight = 99;
    assert_eq!(cfg.endpoints[0].hostname, "cdn.example.test");
    assert_eq!(cfg.users[0].remark, "Disabled");
    assert_eq!(cfg.upstreams[0].weight, 5);

    let pub_cfg = PublicConfig::from_config(&cfg);
    let status = TelegramStatus::from_snapshot(&cfg, &RuntimeSnapshot::default(), NOW_UNIX);
    assert_eq!(pub_cfg.secret_masked, "********eeff");
    assert_eq!(pub_cfg.legacy_secret_masked, "********3210");
    assert!(pub_cfg.legacy_active);
    assert_eq!(status.secret_masked, "********eeff");
    assert_eq!(status.legacy_secret_masked, "********3210");
    assert!(status.legacy_active);
    assert!(!status.legacy_expired_pending_reconcile);
    assert_eq!(status.web_proxies.len(), 2);
    assert_eq!(status.web_proxies[0].id, "ep-cdn");
    assert_eq!(status.web_proxies[0].preset, NetworkPreset::CdnStatic);
    assert_eq!(status.web_proxies[0].carrier_mode, CarrierMode::HttpsLanes);
    assert_eq!(status.web_proxies[1].id, "ep-direct");
    assert_eq!(status.web_proxies[1].preset, NetworkPreset::StaticIp);
    assert_eq!(
        status.web_proxies[1].carrier_mode,
        CarrierMode::WebSocketLanes
    );

    let pub_json = serde_json::to_string(&pub_cfg).unwrap();
    let status_json = serde_json::to_string(&status).unwrap();
    for (label, js) in [("PublicConfig", pub_json.as_str()), ("TelegramStatus", status_json.as_str())] {
        assert_no_secrets(label, js);
        for forbidden in ["tg://", "t.me/", "bridge=", "\"password\""] {
            assert!(!js.contains(forbidden), "{label} leaked {forbidden}: {js}");
        }
    }

    let active: Vec<String> = cfg
        .active_secrets(NOW_UNIX)
        .into_iter()
        .map(|s| s.expose_hex().to_owned())
        .collect();
    assert_eq!(active, vec![SECRET_B, SECRET_A, LEGACY_SECRET]);

    let direct_cfg = TelegramConfig {
        scenario: Scenario::DirectFakeTls,
        ..cfg
    };
    assert!(build_status_web_proxy_links(&direct_cfg).is_empty());

    let mut only_ep = make_ep("ep-only", "only.example.test", false);
    only_ep.enabled = false;
    let single_disabled = TelegramConfig {
        scenario: Scenario::CdnHttp,
        endpoints: vec![only_ep],
        ..TelegramConfig::default()
    };
    let linkable = single_disabled.linkable_endpoints();
    assert_eq!(linkable.len(), 1);
    assert_eq!(linkable[0].id, "ep-only");
}

// Case 08 (парный с Go TestParity9Tg_Case08_RevealScopingLinksAndRateLimit).
#[test]
fn parity9_case08_reveal_scoping_links_and_rate_limit() {
    let cfg = multi_user_config();
    let provider = SynthBridgeProvider;
    let grant = ExplicitRevealGrant::for_explicit_reveal_request();

    assert_eq!(
        resolve_reveal_target(&cfg, None).unwrap().unwrap().id,
        "u-b"
    );

    let mut all_off = cfg.clone();
    all_off.users.truncate(2);
    all_off.users[1].enabled = false;
    assert_eq!(
        resolve_reveal_target(&all_off, None).unwrap().unwrap().id,
        "u-off"
    );

    let rev_b = reveal_user_links(grant, &cfg, Some("u-b"), &provider, |id, rev| {
        id == "u-b" && rev.len() == 16
    })
    .unwrap();
    let want_mt_sec = format!("ee{SECRET_B}79612e7275");
    assert_eq!(rev_b.user_id, "u-b");
    assert_eq!(rev_b.secret.as_ref().map(MtProtoSecret::expose_hex), Some(SECRET_B));
    assert_eq!(rev_b.direct_host, "203.0.113.10");
    assert_eq!(rev_b.direct_port, 8448);
    assert_eq!(rev_b.mtproxy_secret, want_mt_sec);
    assert_eq!(
        rev_b.mtproxy_url,
        format!("tg://proxy?server=203.0.113.10&port=8448&secret={want_mt_sec}")
    );
    assert_eq!(
        rev_b.mtproxy_tme_url,
        format!("https://t.me/proxy?server=203.0.113.10&port=8448&secret={want_mt_sec}")
    );
    assert_eq!(
        rev_b.tg_url,
        format!("tg://webproxy?server=cdn.example.test&secret={SECRET_B}")
    );
    assert_eq!(
        rev_b.tme_url,
        format!("https://t.me/webproxy?server=cdn.example.test&secret={SECRET_B}")
    );
    assert_eq!(rev_b.users.len(), 1);
    assert_eq!(rev_b.users[0].id, "u-b");
    assert_eq!(rev_b.web_proxies.len(), 2);

    let rev_b_json = serde_json::to_string(&rev_b).unwrap();
    for forbidden in [SECRET_A, SECRET_OFF, LEGACY_SECRET] {
        assert!(!rev_b_json.to_ascii_lowercase().contains(forbidden));
    }
    assert_no_secrets("RevealResponse Debug", &format!("{rev_b:?}"));

    let rev_off =
        reveal_user_links(grant, &cfg, Some("u-off"), &provider, |_, _| true).unwrap();
    assert_eq!(rev_off.user_id, "u-off");
    assert_eq!(
        rev_off.secret.as_ref().map(MtProtoSecret::expose_hex),
        Some(SECRET_OFF)
    );
    assert_eq!(rev_off.users.len(), 1);

    for unknown in ["u-missing", "U-B", " u-b", "u-unknown"] {
        assert_eq!(
            reveal_user_links(grant, &cfg, Some(unknown), &provider, |_, _| true),
            Err(RevealError::UserNotFound)
        );
    }

    let mut empty_cfg = cfg.clone();
    empty_cfg.users.clear();
    empty_cfg.secret = None;
    let mut limiter_called = false;
    let empty_rev = reveal_user_links(grant, &empty_cfg, None, &provider, |_, _| {
        limiter_called = true;
        true
    })
    .unwrap();
    assert!(!limiter_called);
    assert!(empty_rev.users.is_empty());
    assert!(empty_rev.secret.is_none());
    assert_eq!(
        reveal_user_links(grant, &empty_cfg, Some("default"), &provider, |_, _| true),
        Err(RevealError::UserNotFound)
    );

    let mut seen_empty = (String::new(), String::new());
    assert_eq!(
        reveal_user_links(grant, &cfg, None, &provider, |id, rev| {
            seen_empty = (id.to_owned(), rev.to_owned());
            false
        }),
        Err(RevealError::RateLimited)
    );
    let mut seen_explicit = (String::new(), String::new());
    assert_eq!(
        reveal_user_links(grant, &cfg, Some("u-b"), &provider, |id, rev| {
            seen_explicit = (id.to_owned(), rev.to_owned());
            false
        }),
        Err(RevealError::RateLimited)
    );
    assert_eq!(seen_empty, seen_explicit);
    assert_eq!(seen_empty.0, "u-b");
    assert_eq!(seen_empty.1.len(), 16);
    assert_ne!(
        provider.secret_revision(&sec(SECRET_B)),
        provider.secret_revision(&sec(SECRET_A))
    );
    assert!(!seen_empty.1.contains(&SECRET_B[..8]));

    let cdn_cfg = TelegramConfig {
        scenario: Scenario::CdnHttp,
        public_hostname: "first.example.test, second.example.test".to_owned(),
        tls_domain: "example.org".to_owned(),
        ..cfg.clone()
    };
    let rev_cdn = reveal_user_links(grant, &cdn_cfg, Some("u-b"), &provider, |_, _| true).unwrap();
    assert!(rev_cdn.direct_host.is_empty());
    assert!(rev_cdn.mtproxy_secret.is_empty());
    assert!(rev_cdn.mtproxy_url.is_empty());
    assert!(rev_cdn.mtproxy_tme_url.is_empty());
    assert_eq!(
        rev_cdn.tg_url,
        format!("tg://webproxy?server=first.example.test&secret={SECRET_B}")
    );

    let direct_cfg = TelegramConfig {
        scenario: Scenario::DirectFakeTls,
        tls_domain: "example.org".to_owned(),
        ..cfg
    };
    let rev_dir =
        reveal_user_links(grant, &direct_cfg, Some("u-b"), &provider, |_, _| true).unwrap();
    assert_eq!(
        rev_dir.mtproxy_secret,
        format!("ee{SECRET_B}6578616d706c652e6f7267")
    );
    assert!(rev_dir.tg_url.is_empty());
    assert!(rev_dir.tme_url.is_empty());
    assert!(rev_dir.bridge_url.is_empty());
    assert!(rev_dir.web_proxies.is_empty());
}

// Case 09 (парный с Go TestParity9Tg_Case09_CandidateTxIdValidation + security-ограничение Rust).
#[test]
fn parity9_case09_candidate_tx_id_validation() {
    for valid in ["tx-1", "tx_2026.01-A", &"a".repeat(128)] {
        assert!(is_valid_candidate_tx_id(valid), "valid={valid:?}");
    }
    for invalid in ["", &"a".repeat(129), "tx/1", "tx\\1", "tx 1", "tx:1"] {
        assert!(!is_valid_candidate_tx_id(invalid), "invalid={invalid:?}");
    }
    // Защита от path-traversal в Rust (не копируем ослабление Go isValidTgTxID).
    for traversal in [".", "..", "a..b"] {
        assert!(!is_valid_candidate_tx_id(traversal), "traversal={traversal:?}");
    }
}

// Case 10 (Rust offline): apply_config_patch, исправления directPort: 0, patch.secret и multi-endpoint портов.
#[test]
fn parity9_case10_settings_patch_and_fixed_gaps() {
    let policy = PortPolicy::go_reference_reserved();

    // 1. directPort: 0 в патче не затирает сохранённый недопустимый порт 443 и не обходит B6.
    let stored_443 = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 443,
        ..TelegramConfig::default()
    };
    let patch_enable_zero =
        ConfigPatch::from_strict_json(r#"{"enabled":true,"directPort":0}"#).unwrap();
    assert!(matches!(
        apply_config_patch(&stored_443, patch_enable_zero, &policy, NOW_UNIX),
        Err(ConfigError::Port(PortError::StoredInvalidDirectPort { .. }))
    ));

    // 2. Отсутствующий directHost сохраняется, пустой "" очищает directHost и снимает WAN (B9).
    let base = multi_user_config();
    let keep = apply_config_patch(
        &base,
        ConfigPatch::from_strict_json(r#"{"tlsDomain":"example.org"}"#).unwrap(),
        &policy,
        NOW_UNIX,
    )
    .unwrap();
    assert_eq!(keep.direct_host, "203.0.113.10");
    assert_eq!(keep.tls_domain, "example.org");

    let cleared = apply_config_patch(
        &keep,
        ConfigPatch::from_strict_json(r#"{"directHost":""}"#).unwrap(),
        &policy,
        NOW_UNIX,
    )
    .unwrap();
    assert!(cleared.direct_host.is_empty());
    assert!(!cleared.opens_direct_wan());

    // 3. patch.secret синхронизирует корневого пользователя в users, переносит старый секрет в legacy
    //    и отклоняет коллизию с другим пользователем.
    let fresh_hex = "112233445566778899aabbccddeeff00";
    let patched_sec = apply_config_patch(
        &base,
        ConfigPatch::from_strict_json(&format!(r#"{{"secret":"DD{fresh_hex}"}}"#)).unwrap(),
        &policy,
        NOW_UNIX,
    )
    .unwrap();
    assert_eq!(
        patched_sec.secret.as_ref().map(MtProtoSecret::expose_hex),
        Some(fresh_hex)
    );
    assert_eq!(
        patched_sec
            .legacy_secret
            .as_ref()
            .map(MtProtoSecret::expose_hex),
        Some(SECRET_A)
    );
    assert_eq!(patched_sec.users[2].secret.expose_hex(), fresh_hex);
    assert!(
        patched_sec
            .active_secrets(NOW_UNIX)
            .iter()
            .any(|s| s.expose_hex() == fresh_hex)
    );

    assert!(
        apply_config_patch(
            &base,
            ConfigPatch::from_strict_json(&format!(r#"{{"secret":"{SECRET_B}"}}"#)).unwrap(),
            &policy,
            NOW_UNIX,
        )
        .is_err()
    );

    // 4. Несколько эндпоинтов из JSON без явных портов (или с портами 8080..9000) разводятся
    //    на 18084/18086, а externalBackend сохраняет свой порт.
    let multi_ep_json = r#"{
        "endpoints": [
            {"id": "  ep-a ", "hostname": "a.example.test", "isCdn": true},
            {"id": "", "hostname": "b.example.test", "listenPort": 8087, "adminPort": 8088, "isCdn": false},
            {"id": "ep-ext", "hostname": "ext.example.test", "listenPort": 8900, "externalBackend": true}
        ]
    }"#;
    let multi_ep = apply_config_patch(
        &base,
        ConfigPatch::from_strict_json(multi_ep_json).unwrap(),
        &policy,
        NOW_UNIX,
    )
    .unwrap();
    assert_eq!(multi_ep.endpoints[0].id, "ep-a");
    assert_eq!(multi_ep.endpoints[0].listen_port, 8084);
    assert_eq!(multi_ep.endpoints[0].admin_port, 8086);
    assert_eq!(multi_ep.endpoints[1].id, "ep-2");
    assert_eq!(multi_ep.endpoints[1].listen_port, 18084);
    assert_eq!(multi_ep.endpoints[1].admin_port, 18086);
    assert_eq!(multi_ep.endpoints[2].listen_port, 8900);

    // 5. Негативные JSON-кейсы (B112): неизвестное поле и хвостовые данные.
    assert!(ConfigPatch::from_strict_json(r#"{"unknownField":true}"#).is_err());
    assert!(ConfigPatch::from_strict_json(r#"{"enabled":false} trailing"#).is_err());
}

// Case 11 (Rust offline): CRUD пользователей, ротация при secret=None, дедупликация legacy-профиля и строгий RFC3339.
#[test]
fn parity9_case11_users_rotation_dedup_and_strict_rfc3339() {
    let mut rng = SeqEntropy {
        next: 0x31,
        fail: false,
    };
    let base = TelegramConfig::default();

    let c1 = create_user(&base, "u-1", "", None, NOW_UNIX, &mut rng).unwrap();
    assert_eq!(c1.users[0].remark, "Пользователь 1");
    assert!(c1.users[0].enabled);

    // Отказ RNG не меняет конфигурацию.
    let mut bad_rng = SeqEntropy {
        next: 0,
        fail: true,
    };
    assert!(matches!(
        create_user(&c1, "u-fail", "Fail", None, NOW_UNIX, &mut bad_rng),
        Err(UserError::EntropyFailed { .. })
    ));

    // Дубликат секрета отклоняется.
    assert!(matches!(
        create_user(
            &c1,
            "u-dup",
            "Dup",
            Some(c1.users[0].secret.expose_hex()),
            NOW_UNIX,
            &mut rng
        ),
        Err(UserError::DuplicateSecret { .. })
    ));

    // Ротация, когда корневой secret == None, не теряет старый секрет пользователя и не оставляет висячий legacy_expires_at.
    let mut unsynced = c1.clone();
    unsynced.secret = None;
    let old_u1 = unsynced.users[0].secret.clone();
    let rotated = rotate_secret(&unsynced, NOW_UNIX, &mut rng).unwrap();
    assert_eq!(rotated.legacy_secret.as_ref(), Some(&old_u1));
    assert_eq!(rotated.secret.as_ref(), Some(&rotated.users[0].secret));
    assert_ne!(rotated.users[0].secret, old_u1);
    assert!(rotated.legacy_expires_at.is_some());

    // Очистка просроченного legacy без фонового таймера.
    let mut exp_cfg = rotated.clone();
    assert!(!reconcile_expired_legacy(&mut exp_cfg, NOW_UNIX + 60));
    assert!(reconcile_expired_legacy(
        &mut exp_cfg,
        NOW_UNIX + DEFAULT_LEGACY_GRACE_SECS + 1
    ));
    assert!(exp_cfg.legacy_secret.is_none());
    assert!(exp_cfg.legacy_expires_at.is_none());

    // Удаление последнего пользователя очищает всё; повторная ротация возвращает NotFound.
    let empty = delete_user(&rotated, "u-1").unwrap();
    assert!(empty.users.is_empty());
    assert!(empty.secret.is_none());
    assert!(empty.legacy_secret.is_none());
    assert!(empty.legacy_expires_at.is_none());
    assert!(matches!(
        rotate_secret(&empty, NOW_UNIX, &mut rng),
        Err(UserError::NotFound { .. })
    ));
    assert!(matches!(
        update_user(&empty, "u-missing", &UpdateUserOptions::default(), &mut rng),
        Err(UserError::NotFound { .. })
    ));

    // Дедупликация legacy-профиля при совпадении секрета с активным пользователем (B56).
    let mut dup_legacy = multi_user_config();
    dup_legacy.legacy_secret = Some(sec(SECRET_B));
    let prof_doc =
        render_endpoint_profiles(&dup_legacy.endpoints[0], &dup_legacy, &sec(DUMMY_SECRET), NOW_UNIX)
            .unwrap();
    assert_eq!(prof_doc.profiles.len(), 2);
    assert!(!prof_doc.profiles.iter().any(|p| p.name == "legacy"));

    // Строгий RFC3339: отклоняются знаки '+' внутри полей даты/времени и невалидные даты.
    for bad_ts in [
        "+026-01-01T00:00:00Z",
        "2026-+1-01T00:00:00Z",
        "2026-01-01T+0:00:00Z",
        "2023-02-29T00:00:00Z",
        "2026-01-01T00:00:00++1:00",
    ] {
        assert_eq!(parse_rfc3339_utc(bad_ts), None, "bad_ts={bad_ts:?}");
    }
    let ok_ts = parse_rfc3339_utc("2026-06-15T12:00:00Z").unwrap();
    assert_eq!(
        parse_rfc3339_utc("2026-06-15T15:00:00+03:00"),
        Some(ok_ts)
    );
}

// Case 12 (Rust offline): tproxy config/profiles рендер и валидация, base_path в reveal и оркестрация кандидата.
#[test]
fn parity9_case12_tproxy_render_base_path_and_candidate_orchestration() {
    // 1. Рендер tproxy config.json (low RAM vs high RAM, base_path, external_backend -> None).
    let mut ep = make_ep("ep-1", "edge.example.test", true);
    ep.preset = Some(NetworkPreset::CdnKeenDns);
    ep.base_path = "tg-relay".to_owned();
    ep.public_upstream = "http://127.0.0.1:3000".to_owned();

    let low_json = render_endpoint_tproxy_config_json(&ep, "profiles.json", "token.key", 256)
        .unwrap()
        .unwrap();
    let validated_low = validate_tproxy_config_json(&low_json, None).unwrap();
    assert_eq!(validated_low.base_path, "tg-relay");
    assert_eq!(validated_low.public_upstream, "http://127.0.0.1:3000");
    assert_eq!(validated_low.limits.carrier_batch_bytes, 512 * 1024);
    assert_eq!(validated_low.limits.max_sessions_global, 16);

    let high_json = render_endpoint_tproxy_config_json(&ep, "profiles.json", "token.key", 512)
        .unwrap()
        .unwrap();
    let validated_high = validate_tproxy_config_json(&high_json, None).unwrap();
    assert_eq!(validated_high.limits.carrier_batch_bytes, 2 * 1024 * 1024);

    let mut ext_ep = ep.clone();
    ext_ep.external_backend = true;
    assert!(
        render_endpoint_tproxy_config_json(&ext_ep, "profiles.json", "token.key", 256)
            .unwrap()
            .is_none()
    );

    // 2. base_path сохраняется и в web_proxies[0].bridge_url, и в верхнем bridge_url при совпадении хоста (B26, B54).
    let mut bp_cfg = multi_user_config();
    bp_cfg.endpoints[0].base_path = "tg-relay".to_owned();
    let provider = SynthBridgeProvider;
    let grant = ExplicitRevealGrant::for_explicit_reveal_request();
    let rev_bp = reveal_user_links(grant, &bp_cfg, Some("u-b"), &provider, |_, _| true).unwrap();
    assert!(rev_bp.web_proxies[0].bridge_url.contains("/tg-relay/?bridge="));
    assert_eq!(rev_bp.bridge_url, rev_bp.web_proxies[0].bridge_url);

    // 3. Офлайн-оркестрация кандидата: direct_fake_tls пропускает валидатор, multi-endpoint порты
    //    8080..9000 разводятся, конфликт параллельного кандидата -> OperationInProgress,
    //    откат не запускает ранее остановленных исполнителей и редактирует секреты в ошибках.
    let mut orch =
        TelegramOrchestrator::new(TelegramConfig::default(), OrchestratorOptions::new(sec(DUMMY_SECRET)));
    let mut rt = InMemoryRuntime {
        web_validator_err: Some(format!("bad web with {SECRET_A}")),
        ..InMemoryRuntime::default()
    };
    let mut fw = InMemoryFirewall::default();

    let direct_cand = TelegramConfig {
        enabled: true,
        scenario: Scenario::DirectFakeTls,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        secret: Some(sec(SECRET_A)),
        users: vec![TelegramUser {
            id: "u-1".to_owned(),
            remark: "Main".to_owned(),
            secret: sec(SECRET_A),
            enabled: true,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        }],
        ..TelegramConfig::default()
    };
    let h1 = orch
        .stage_candidate("tx-p9-1", direct_cand.clone(), &mut rt, NOW_UNIX)
        .unwrap();
    assert_eq!(rt.web_validator_calls, 0);
    assert!(matches!(
        orch.stage_candidate("tx-p9-dup", direct_cand, &mut rt, NOW_UNIX),
        Err(CandidateError::OperationInProgress { .. })
    ));
    orch.commit_staged(&h1, &mut rt, &mut fw, NOW_UNIX).unwrap();
    orch.finalize_staged(&h1).unwrap();
    assert!(matches!(
        orch.rollback_staged(&h1, &mut rt, &mut fw, NOW_UNIX),
        Err(CandidateError::StaleOperation { .. })
    ));

    // Ошибка валидации веб-прокси очищена от секрета.
    let mut multi_cand = multi_user_config();
    multi_cand.endpoints.truncate(2);
    multi_cand.endpoints[1].listen_port = 8087;
    multi_cand.endpoints[1].admin_port = 8088;
    let web_err = orch
        .stage_candidate("tx-p9-web-fail", multi_cand.clone(), &mut rt, NOW_UNIX)
        .unwrap_err();
    assert!(!web_err.to_string().contains(SECRET_A));

    // Успешный staged/commit с санитизацией портов 8087/8088 -> 18084/18086.
    rt.web_validator_err = None;
    rt.calls.clear();
    let rep = orch
        .apply_candidate("tx-p9-web-ok", multi_cand, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert_eq!(rep.generation, 2);
    let active = orch.active_config_copy();
    assert_eq!(active.endpoints[1].listen_port, 18084);
    assert_eq!(active.endpoints[1].admin_port, 18086);
    assert!(rt.artifacts.contains_key("config.json"));
    assert!(rt.artifacts.contains_key("config_ep-direct.json"));
    let mtg_pos = rt.calls.iter().position(|c| c.starts_with("mtg.apply:")).unwrap();
    let tproxy_pos = rt.calls.iter().position(|c| c.starts_with("tproxy.apply:")).unwrap();
    let mux_pos = rt.calls.iter().position(|c| c.starts_with("mux.start:")).unwrap();
    assert!(mtg_pos < tproxy_pos && tproxy_pos < mux_pos);
    assert_eq!(fw.calls, vec![(8443, true), (8448, true)]);

    // Откат при сбое готовности сохраняет ранее остановленный mtg остановленным (B13).
    rt.state = RuntimeRunningState {
        workers: DirectRuntimeState {
            direct_running: false,
            raw_running: false,
            web_running: true,
        },
        mux_running: true,
        mux_port: Some(8085),
    };
    rt.readiness_err = Some(format!("readiness failed for {SECRET_B} pass={SOCKS_PASS}"));
    let mut next_port = active.clone();
    next_port.direct_port = 9443;
    let ready_err = orch
        .apply_candidate("tx-p9-ready-fail", next_port, &mut rt, &mut fw, NOW_UNIX)
        .unwrap_err();
    assert!(matches!(
        ready_err,
        CandidateError::ReadinessFailed {
            entered_recovery: false,
            ..
        }
    ));
    assert_no_secrets("ReadinessFailed error", &ready_err.to_string());
    assert!(!orch.last_observed_runtime().mtg_running());
    assert!(orch.last_observed_runtime().web_running());
    assert!(orch.last_observed_runtime().mux_running);
}

// Case 13 (парный с Go TestParity9Tg_Case13_TproxyConfigPrimitivesAndDefaults + валидация JSON tproxy).
#[test]
fn parity9_case13_tproxy_config_primitives_and_defaults() {
    const _: () = assert!(MAX_BASE_PATH_LENGTH == 128);
    const _: () = assert!(MAX_CARRIER_BATCH_BYTES == 2 * 1024 * 1024);

    let label_63 = format!("{}.example", "a".repeat(63));
    for host in [
        "site.example",
        "xn--bcher-kva.example",
        "a.b.example",
        "a.b.123",
        &label_63,
    ] {
        assert!(
            validate_tproxy_hostname(host).is_ok(),
            "valid host={host:?}"
        );
    }

    let label_64 = format!("{}.example", "a".repeat(64));
    let too_long_host = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(63)
    );
    for host in [
        "",
        "localhost",
        "127.0.0.1",
        "[::1]",
        "::1",
        "https://site.example",
        "Site.example",
        "bücher.example",
        "site.example.",
        "site.example:443",
        "site/example",
        r"site\example",
        "site..example",
        "-site.example",
        "site-.example",
        "site_example.com",
        &label_64,
        &too_long_host,
    ] {
        assert!(
            validate_tproxy_hostname(host).is_err(),
            "invalid host={host:?}"
        );
    }

    let bp_128 = "a".repeat(128);
    for bp in ["", "a", "dobry-cola-super-app", "MixedCase", "a/b/c9_x-y", &bp_128] {
        assert!(validate_base_path(bp).is_ok(), "valid base_path={bp:?}");
    }
    let bp_129 = "a".repeat(129);
    for bp in [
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
        &bp_129,
    ] {
        assert!(validate_base_path(bp).is_err(), "invalid base_path={bp:?}");
    }
    assert_eq!(wire_base(""), "/");
    assert_eq!(wire_base("a/b"), "/a/b/");

    let upper_a_padded = format!("  {} \t", SECRET_A.to_ascii_uppercase());
    let dd_lower = format!("dd{SECRET_A}");
    let dd_upper = format!("DD{}", SECRET_A.to_ascii_uppercase());
    for (raw, want_len) in [
        (SECRET_A, 16usize),
        (upper_a_padded.as_str(), 16),
        ("ee112233445566778899aabbccddeeff", 16),
        (dd_lower.as_str(), 17),
        (dd_upper.as_str(), 17),
        ("ABEiM0RVZneImaq7zN3u_w", 16),
        ("ABEiM0RVZneImaq7zN3u_w==", 16),
        ("3QARIjNEVWZ3iJmqu8zd7v8", 17),
        ("3QARIjNEVWZ3iJmqu8zd7v8=", 17),
    ] {
        assert_eq!(
            validate_tproxy_profile_secret(raw),
            Ok(want_len),
            "valid secret={raw:?}"
        );
    }

    let ee_34 = format!("ee{SECRET_A}");
    for bad in [
        "",
        "   ",
        "001122",
        "00112233445566778899aabbccddeef",
        ee_34.as_str(),
        "7gARIjNEVWZ3iJmqu8zd7v8",
        "ABEiM0RVZneImaq7zN3u",
        "AAAAAAAAAAAAAAAAAAAAAAAA",
        "not!valid!base64",
    ] {
        assert!(
            validate_tproxy_profile_secret(bad).is_err(),
            "invalid secret={bad:?}"
        );
    }

    // Проверка точных дефолтов tproxy (совпадают с Go tproxyconfig.Defaults()).
    let minimal_cfg = validate_tproxy_config_json(
        r#"{
            "public_hostname": "site.example",
            "public_fallback": "builtin",
            "profiles_file": "profiles.json"
        }"#,
        None,
    )
    .unwrap();
    assert_eq!(minimal_cfg.listen, "127.0.0.1:8080");
    assert_eq!(minimal_cfg.admin_listen, "127.0.0.1:8081");
    assert_eq!(minimal_cfg.static_routes, "legacy");
    assert_eq!(minimal_cfg.token_key_file, "token.key");
    let lim = &minimal_cfg.limits;
    assert_eq!(lim.max_header_bytes, 16 * 1024);
    assert_eq!(lim.max_body_bytes, 2 * 1024 * 1024);
    assert_eq!(lim.max_frame_payload, 1024 * 1024);
    assert_eq!(lim.carrier_batch_bytes, 2 * 1024 * 1024);
    assert_eq!(lim.max_streams_per_session, 128);
    assert_eq!(lim.max_closed_stream_ids, 4096);
    assert_eq!(lim.max_pending_per_session, 32 * 1024 * 1024);
    assert_eq!(lim.max_pending_global, 512 * 1024 * 1024);
    assert_eq!(lim.max_pending_items_per_session, 16 * 1024);
    assert_eq!(lim.max_pending_items_global, 256 * 1024);
    assert_eq!(lim.max_sessions_per_ip, 0);
    assert_eq!(lim.max_sessions_global, 128);
    assert_eq!(lim.max_streams_global, 4096);
    assert_eq!(lim.max_backend_dials_in_flight, 256);
    assert_eq!(lim.new_sessions_per_minute, 600);
    assert_eq!(lim.new_sessions_burst, 128);
    assert_eq!(lim.new_streams_per_minute, 6000);
    assert_eq!(lim.new_streams_burst, 512);
    assert_eq!(lim.max_bootstraps_per_ip, 0);
    assert_eq!(lim.max_bootstraps_global, 512);
    assert_eq!(lim.new_bootstraps_per_minute, 1200);
    assert_eq!(lim.new_bootstraps_burst, 256);
    assert_eq!(lim.max_profiles, 32);
    assert_eq!(minimal_cfg.timeouts.backend_dial, "5s");
    assert_eq!(minimal_cfg.timeouts.long_poll, "25s");
    assert_eq!(minimal_cfg.timeouts.reconnect_grace, "2m");
    assert_eq!(minimal_cfg.timeouts.bootstrap_lifetime, "2m");
    assert_eq!(minimal_cfg.timeouts.read_header, "10s");
    assert_eq!(minimal_cfg.timeouts.idle, "75s");
    assert_eq!(minimal_cfg.timeouts.shutdown, "15s");

    let clamped = ProfileLimits {
        max_streams: 32,
        ..ProfileLimits::default()
    }
    .with_defaults(lim);
    assert_eq!(clamped.max_sessions, 128);
    assert_eq!(clamped.max_streams, 32);
    assert_eq!(clamped.max_streams_per_session, 32);
    assert_eq!(clamped.max_backend_dials_in_flight, 32);
    assert_eq!(clamped.max_pending_per_session, 32 * 1024 * 1024);
    assert_eq!(clamped.new_sessions_per_minute, 600);
    assert_eq!(clamped.new_sessions_burst, 128);
    assert_eq!(clamped.new_streams_per_minute, 6000);
    assert_eq!(clamped.new_streams_burst, 512);

    // Проверка положительных Go-длительностей в timeouts.idle (включая дробные и sub-ms).
    for dur in [
        r#""5s""#,
        r#""2m""#,
        r#""1.5s""#,
        r#""0.5m""#,
        r#"".5s""#,
        r#""1.s""#,
        r#""1m30s""#,
        r#""500ms""#,
        r#""100us""#,
        r#""100µs""#,
        r#""500ns""#,
        r#""+5s""#,
    ] {
        let doc = format!(
            r#"{{"public_hostname":"site.example","public_fallback":"builtin","profiles_file":"profiles.json","timeouts":{{"idle":{dur}}}}}"#
        );
        assert!(
            validate_tproxy_config_json(&doc, None).is_ok(),
            "valid duration={dur}"
        );
    }
    for bad_dur in [
        r#""0s""#,
        r#""-5s""#,
        r#""""#,
        r#""5""#,
        r#""5d""#,
        r#"" 5s""#,
        r#""5s ""#,
        r#""1.2.3s""#,
        r#"".""#,
        r#"".s""#,
        r#""9999999h""#,
        "5000",
    ] {
        let doc = format!(
            r#"{{"public_hostname":"site.example","public_fallback":"builtin","profiles_file":"profiles.json","timeouts":{{"idle":{bad_dur}}}}}"#
        );
        assert!(
            validate_tproxy_config_json(&doc, None).is_err(),
            "invalid duration={bad_dur}"
        );
    }

    // Негативные проверки validate_tproxy_config_json (пробелы в адресах, пустой token_key_file,
    // public_upstream петля, несколько публичных источников, unknown field, trailing data).
    for bad_cfg in [
        r#"{"public_hostname":"site.example","listen":" 127.0.0.1:8080","public_fallback":"builtin","profiles_file":"profiles.json"}"#,
        r#"{"public_hostname":"site.example","admin_listen":"127.0.0.1:8081 ","public_fallback":"builtin","profiles_file":"profiles.json"}"#,
        r#"{"public_hostname":"site.example","public_upstream":" http://127.0.0.1:3000","profiles_file":"profiles.json"}"#,
        r#"{"public_hostname":"site.example","public_fallback":"builtin","token_key_file":"","profiles_file":"profiles.json"}"#,
        r#"{"public_hostname":"site.example","public_fallback":"builtin","profiles_file":""}"#,
        r#"{"public_hostname":"site.example","public_dir":"/srv/www","public_fallback":"builtin","profiles_file":"profiles.json"}"#,
        r#"{"public_hostname":"site.example","listen":"127.0.0.1:8084","public_upstream":"http://127.0.0.1:8084","profiles_file":"profiles.json"}"#,
        r#"{"public_hostname":"site.example","public_fallback":"builtin","profiles_file":"profiles.json","extra":1}"#,
        r#"{"public_hostname":"site.example","public_fallback":"builtin","profiles_file":"profiles.json"} trailing"#,
    ] {
        assert!(
            validate_tproxy_config_json(bad_cfg, None).is_err(),
            "bad tproxy config accepted: {bad_cfg}"
        );
    }

    // Проверка profiles.json: пустая строка carrier_mode -> https (Go CarrierMode.WithDefault),
    // пробелы в backend -> ошибка, дубликат декодированного секрета hex vs base64url -> ошибка без утечки.
    let valid_profiles = format!(
        r#"{{"profiles":[
            {{"name":"p-empty-mode","secret":"{SECRET_A}","backend":"127.0.0.1:2398","carrier_mode":""}},
            {{"name":"p-dd","secret":"3QARIjNEVWZ3iJmqu8zd7v8","backend":"[::1]:2398","limits":{{"max_streams":32}}}}
        ]}}"#
    );
    let validated_profs = validate_tproxy_profiles_json(&valid_profiles, lim).unwrap();
    assert_eq!(validated_profs.len(), 2);
    assert_eq!(validated_profs[0].carrier_mode, CarrierMode::Https);
    assert_eq!(validated_profs[0].secret_len_bytes, 16);
    assert_eq!(validated_profs[1].carrier_mode, CarrierMode::Https);
    assert_eq!(validated_profs[1].secret_len_bytes, 17);
    assert_eq!(validated_profs[1].limits.max_streams_per_session, 32);
    assert_eq!(validated_profs[1].limits.max_backend_dials_in_flight, 32);

    // Дубликат декодированного секрета в разных форматах (hex + raw base64url).
    let dup_secret_profiles = format!(
        r#"{{"profiles":[
            {{"name":"p1","secret":"{SECRET_A}","backend":"127.0.0.1:2398"}},
            {{"name":"p2","secret":"ABEiM0RVZneImaq7zN3u_w","backend":"127.0.0.1:2398"}}
        ]}}"#
    );
    let dup_err = validate_tproxy_profiles_json(&dup_secret_profiles, lim).unwrap_err();
    assert_no_secrets("duplicate secret error", &dup_err.to_string());

    // Пробелы вокруг backend, неподдерживаемый carrier_mode, превышение max_streams_per_session > max_streams.
    for bad_profs in [
        format!(
            r#"{{"profiles":[{{"name":"p1","secret":"{SECRET_A}","backend":" 127.0.0.1:2398"}}]}}"#
        ),
        format!(
            r#"{{"profiles":[{{"name":"p1","secret":"{SECRET_A}","backend":"127.0.0.1:2398","carrier_mode":"grpc"}}]}}"#
        ),
        format!(
            r#"{{"profiles":[{{"name":"p1","secret":"{SECRET_A}","backend":"127.0.0.1:2398","limits":{{"max_streams":16,"max_streams_per_session":32}}}}]}}"#
        ),
    ] {
        assert!(
            validate_tproxy_profiles_json(&bad_profs, lim).is_err(),
            "bad profiles accepted: {bad_profs}"
        );
    }
}

// Case 14 (парный с Go TestParity9Tg_Case14_DisabledCandidatePortAndLegacyRules + оркестрация и рендер tproxy).
#[test]
fn parity9_case14_disabled_candidate_port_and_legacy_rules() {
    let policy = PortPolicy::go_reference_reserved();

    for legacy_port in [443u16, 2222] {
        let stored_off = TelegramConfig {
            enabled: false,
            scenario: Scenario::Dual,
            direct_host: "203.0.113.10".to_owned(),
            direct_port: legacy_port,
            ..TelegramConfig::default()
        };

        // 1. Выключенный кандидат, сохраняющий legacy-порт -> разрешён.
        let edit_disabled = TelegramConfig {
            tls_domain: "example.org".to_owned(),
            ..stored_off.clone()
        };
        assert!(validate_direct_port_transition(&stored_off, &edit_disabled, &policy).is_ok());

        // 2. Остановка работающего сервиса с legacy-портом -> разрешена.
        let running_legacy = TelegramConfig {
            enabled: true,
            ..stored_off.clone()
        };
        assert!(validate_direct_port_transition(&running_legacy, &stored_off, &policy).is_ok());

        // 3. Запуск в cdn_http на legacy-порте -> разрешён.
        let cdn_start = TelegramConfig {
            enabled: true,
            scenario: Scenario::CdnHttp,
            ..stored_off.clone()
        };
        assert!(validate_direct_port_transition(&stored_off, &cdn_start, &policy).is_ok());

        // 4. Переключение cdn_http -> dual на работающем сервисе -> отказ с подсказкой.
        let cdn_to_dual = TelegramConfig {
            scenario: Scenario::Dual,
            ..cdn_start.clone()
        };
        let err_switch = validate_direct_port_transition(&cdn_start, &cdn_to_dual, &policy)
            .unwrap_err();
        assert!(matches!(
            err_switch,
            PortError::StoredInvalidDirectPort { .. }
        ));
        assert!(err_switch.to_string().contains("Смените прямой порт"));

        // 5. Запуск прямого режима на сохранённом legacy-порте -> отказ с подсказкой.
        let err_start = validate_direct_port_transition(&stored_off, &running_legacy, &policy)
            .unwrap_err();
        assert!(matches!(
            err_start,
            PortError::StoredInvalidDirectPort { .. }
        ));
        assert!(err_start.to_string().contains("Смените прямой порт"));

        // 6. Выключенный кандидат с починкой на 8443 -> разрешён.
        let repaired_disabled = TelegramConfig {
            direct_port: DEFAULT_DIRECT_PORT,
            ..stored_off.clone()
        };
        assert!(validate_direct_port_transition(&stored_off, &repaired_disabled, &policy).is_ok());
    }

    // 7. Выключенный кандидат с явной записью нового недопустимого/резервного порта -> отказ без подсказки.
    let base_disabled = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        direct_port: DEFAULT_DIRECT_PORT,
        ..TelegramConfig::default()
    };
    for bad_port in [443u16, 8085] {
        let cand = TelegramConfig {
            direct_port: bad_port,
            ..base_disabled.clone()
        };
        let err = validate_direct_port_transition(&base_disabled, &cand, &policy).unwrap_err();
        assert!(!matches!(err, PortError::StoredInvalidDirectPort { .. }));
        assert!(!err.to_string().contains("Смените прямой порт"));
    }

    // 8. Выключенный кандидат с коллизией портов 9999==9999 и невалидным cover_upstream:
    //    допустим пока выключен, отклоняется при включении.
    let disabled_collide = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        listen_port: 9999,
        direct_port: 9999,
        cover_upstream: "http://localhost:3000".to_owned(),
        ..TelegramConfig::default()
    };
    assert!(validate_direct_port_transition(&base_disabled, &disabled_collide, &policy).is_ok());
    assert!(validate_ports_and_upstreams(&disabled_collide).is_ok());
    let enabled_collide = TelegramConfig {
        enabled: true,
        ..disabled_collide.clone()
    };
    assert!(validate_ports_and_upstreams(&enabled_collide).is_err());

    // 9. Сквозная проверка через TelegramOrchestrator (выключенный кандидат, legacy 443, direct_port=0 -> 8443).
    let mut opts = OrchestratorOptions::new(sec(DUMMY_SECRET));
    opts.port_policy = PortPolicy::go_reference_reserved();
    let legacy_running_cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 443,
        endpoints: vec![make_ep("ep-1", "edge.example.test", true)],
        users: vec![TelegramUser {
            id: "u-1".to_owned(),
            remark: "Main".to_owned(),
            secret: sec(SECRET_A),
            enabled: true,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        }],
        secret: Some(sec(SECRET_A)),
        ..TelegramConfig::default()
    };
    let mut orch = TelegramOrchestrator::new(legacy_running_cfg, opts);
    let mut rt = InMemoryRuntime {
        web_validator_err: Some("must not run when disabled".to_owned()),
        ..InMemoryRuntime::default()
    };
    let mut fw = InMemoryFirewall::default();

    // Остановка через stop сохраняет 443 и не вызывает валидатор веб-прокси.
    orch.stop("tx-p9-stop-443", &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert!(!orch.active_config_copy().enabled);
    assert_eq!(orch.active_config_copy().direct_port, 443);
    assert_eq!(rt.web_validator_calls, 0);

    // Повторный start на сохранённом 443 -> StoredInvalidDirectPort с подсказкой.
    match orch.start("tx-p9-start-443", &mut rt, &mut fw, NOW_UNIX) {
        Err(CandidateError::Port(err)) => {
            assert!(matches!(*err, PortError::StoredInvalidDirectPort { .. }));
            assert!(err.to_string().contains("Смените прямой порт"));
        }
        other => panic!("expected StoredInvalidDirectPort, got {other:?}"),
    }

    // Выключенный кандидат с direct_port: 0 нормализуется к 8443 и проходит без web-валидации.
    let mut cand_zero = orch.active_config_copy();
    cand_zero.direct_port = 0;
    cand_zero.listen_port = 9999;
    cand_zero.cover_upstream = "http://localhost:3000".to_owned();
    orch.apply_candidate("tx-p9-disabled-zero", cand_zero, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert_eq!(orch.active_config_copy().direct_port, DEFAULT_DIRECT_PORT);
    assert_eq!(rt.web_validator_calls, 0);

    // Явная запись недопустимого порта 443 на выключенном кандидате (в т.ч. в cdn_http) отклоняется заранее.
    let mut cand_bad_cdn = orch.active_config_copy();
    cand_bad_cdn.scenario = Scenario::CdnHttp;
    cand_bad_cdn.direct_port = 443;
    match orch.stage_candidate("tx-p9-bad-cdn-443", cand_bad_cdn, &mut rt, NOW_UNIX) {
        Err(CandidateError::Port(err)) => {
            assert_eq!(*err, PortError::OutOfRange { port: 443 });
        }
        other => panic!("expected OutOfRange(443), got {other:?}"),
    }

    // 10. Round-trip проверки чистого рендера render_endpoint_tproxy_config_json -> validate_tproxy_config_json.
    // Q14: по умолчанию в 3.0 рендер не открывает отдельный admin_listen (:8086), но при явном
    // совпадении listen и admin_listen валидатор обязан отклонить конфиг.
    let mut same_port_ep = make_ep("ep-same", "edge.example.test", true);
    same_port_ep.listen_port = 8084;
    same_port_ep.admin_port = 8084;
    let same_port_json =
        render_endpoint_tproxy_config_json(&same_port_ep, "profiles.json", "token.key", 512)
            .unwrap()
            .unwrap();
    let rendered_same = validate_tproxy_config_json(&same_port_json, None).unwrap();
    assert!(rendered_same.admin_listen.is_empty());
    let explicit_same_admin_json =
        same_port_json.replace("\"admin_listen\": \"\"", "\"admin_listen\": \"127.0.0.1:8084\"");
    assert!(validate_tproxy_config_json(&explicit_same_admin_json, None).is_err());

    let mut loop_ep = make_ep("ep-loop", "edge.example.test", true);
    loop_ep.public_upstream = "http://127.0.0.1:8084".to_owned();
    let loop_json =
        render_endpoint_tproxy_config_json(&loop_ep, "profiles.json", "token.key", 512)
            .unwrap()
            .unwrap();
    assert!(validate_tproxy_config_json(&loop_json, None).is_err());

    let bad_host_ep = make_ep("ep-host", "localhost", true);
    let bad_host_json =
        render_endpoint_tproxy_config_json(&bad_host_ep, "profiles.json", "token.key", 512)
            .unwrap()
            .unwrap();
    assert!(validate_tproxy_config_json(&bad_host_json, None).is_err());

    let mut bad_bp_ep = make_ep("ep-bp", "edge.example.test", true);
    bad_bp_ep.base_path = "/leading".to_owned();
    assert!(render_endpoint_tproxy_config_json(&bad_bp_ep, "profiles.json", "token.key", 512).is_err());
}
