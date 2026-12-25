//! Тесты модели пользователей, секретов, защиты от утечек в Debug/ошибках/статусе,
//! статистики, разделения прав и явной выдачи ссылок (`B15`–`B20`, `B23`–`B29`, `B41`, `B79`, `B85`, `B93`).

use awgm_mod_telegram::*;

const SYNTH_MAIN: &str = "0123456789abcdef0123456789abcdef";
const SYNTH_USER_A: &str = "a1a1a1a1b2b2b2b2c3c3c3c3d4d4d4d4";
const SYNTH_USER_B: &str = "e5e5e5e5f6f6f6f6a7a7a7a7b8b8b8b8";
const SYNTH_LEGACY: &str = "fedcba9876543210fedcba9876543210";
const SYNTH_SOCKS_PASS: &str = "S0cks-P@ss-4821-synth";

struct SeqEntropy {
    next: u8,
    fail: bool,
}

impl EntropySource for SeqEntropy {
    fn next_secret_bytes(&mut self) -> Result<[u8; 16], String> {
        if self.fail {
            return Err("rng unavailable".to_owned());
        }
        let b = self.next;
        self.next = self.next.wrapping_add(1);
        Ok([b; 16])
    }
}

struct FakeBridgeProvider;

impl BridgeCapabilityProvider for FakeBridgeProvider {
    fn derive_bridge_capability(
        &self,
        host: &str,
        base_path: &str,
        secret: &MtProtoSecret,
    ) -> String {
        // Синтетический детерминированный маркер для тестов без криптографии.
        let tail = &secret.expose_hex()[24..];
        format!("fake-cap-{host}-{base_path}-{tail}")
    }

    fn secret_revision(&self, secret: &MtProtoSecret) -> String {
        // Синтетическая ревизия без раскрытия исходного секрета.
        let bytes = secret.expose_hex().as_bytes();
        let mut acc: u64 = 0xcbf29ce484222325;
        for &b in bytes {
            acc ^= u64::from(b);
            acc = acc.wrapping_mul(0x100000001b3);
        }
        format!("{acc:016x}")
    }
}

fn multi_user_fixture() -> TelegramConfig {
    TelegramConfig {
        schema: CURRENT_SCHEMA_VERSION,
        enabled: true,
        scenario: Scenario::Dual,
        listen_port: 8085,
        admin_port: 8086,
        public_hostname: "cdn.example.test".to_owned(),
        direct_host: "home.example.test".to_owned(),
        direct_port: 8448,
        tls_domain: "home.example.test".to_owned(),
        secret: Some(MtProtoSecret::normalize(SYNTH_MAIN).unwrap()),
        legacy_secret: Some(MtProtoSecret::normalize(SYNTH_LEGACY).unwrap()),
        legacy_expires_at: Some("2099-01-01T00:00:00Z".to_owned()),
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
        ],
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
                password: Some(SecretString::new(SYNTH_SOCKS_PASS)),
                weight: 1,
                enabled: true,
            },
        ],
        users: vec![
            TelegramUser {
                id: "u-a".to_owned(),
                remark: "Alice".to_owned(),
                secret: MtProtoSecret::normalize(SYNTH_USER_A).unwrap(),
                enabled: true,
                created_at: "2026-01-01T00:00:00Z".to_owned(),
            },
            TelegramUser {
                id: "u-b".to_owned(),
                remark: "Bob".to_owned(),
                secret: MtProtoSecret::normalize(SYNTH_USER_B).unwrap(),
                enabled: false,
                created_at: "2026-01-02T00:00:00Z".to_owned(),
            },
        ],
        ..TelegramConfig::default()
    }
}

// B15: TestNormalizeMTProtoSecret и защита ошибок от утечки входного секрета.
#[test]
fn b15_normalize_mtproto_secret_and_errors_never_echo_input() {
    let raw = "00112233445566778899aabbccddeeff";
    assert_eq!(
        MtProtoSecret::normalize(&format!("  {} ", raw.to_ascii_uppercase()))
            .unwrap()
            .expose_hex(),
        raw
    );
    assert_eq!(
        MtProtoSecret::normalize(&format!("dd{raw}"))
            .unwrap()
            .expose_hex(),
        raw
    );
    // hex("yandex.ru") = 79616e6465782e7275
    assert_eq!(
        MtProtoSecret::normalize(&format!("ee{raw}79616e6465782e7275"))
            .unwrap()
            .expose_hex(),
        raw
    );

    let secret_like_bad = "aa00112233445566778899aabbccddeeff";
    for bad in [
        "",
        "1234",
        "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
        &format!("ee{raw}"),
        secret_like_bad,
    ] {
        let err = MtProtoSecret::normalize(bad).expect_err("должна быть ошибка");
        let err_msg = err.to_string();
        assert!(!err_msg.contains(raw), "ошибка раскрыла секрет: {err_msg}");
        assert!(
            !err_msg.contains(secret_like_bad),
            "ошибка раскрыла входную строку: {err_msg}"
        );
    }
}

// B16, B17, B18, B19, B20: полный цикл CRUD пользователей, сбой энтропии, удаление последнего и ротация.
#[test]
fn b16_b17_b18_b19_b20_user_lifecycle_and_rotation() {
    let mut rng = SeqEntropy {
        next: 0x21,
        fail: false,
    };
    let now = 1_700_000_000i64;
    let base = TelegramConfig::default();

    // B16: создание пользователя с пустым remark и генерацией секрета.
    let c1 = create_user(&base, "default", "", None, now, &mut rng).unwrap();
    assert_eq!(c1.users.len(), 1);
    assert_eq!(c1.users[0].remark, "Пользователь 1");
    assert!(c1.users[0].enabled);
    assert_eq!(c1.users[0].created_at, format_rfc3339_utc(now));
    assert_eq!(c1.secret.as_ref(), Some(&c1.users[0].secret));

    // B17: отказ RNG прерывает операцию без изменения.
    let mut bad_rng = SeqEntropy {
        next: 0,
        fail: true,
    };
    assert!(matches!(
        create_user(&c1, "u-fail", "Fail", None, now, &mut bad_rng),
        Err(UserError::EntropyFailed { .. })
    ));

    // B17: дубликат секрета отклоняется.
    let existing_hex = c1.users[0].secret.expose_hex().to_owned();
    assert!(matches!(
        create_user(&c1, "u-dup", "Dup", Some(&existing_hex), now, &mut rng),
        Err(UserError::DuplicateSecret { .. })
    ));

    // B18: обновление имени, флага, ручная нормализация и перегенерация, а также NotFound.
    let c2 = create_user(&c1, "u-2", "Второй", Some(SYNTH_USER_B), now, &mut rng).unwrap();
    let updated = update_user(
        &c2,
        "u-2",
        &UpdateUserOptions {
            remark: Some("Переименован".to_owned()),
            enabled: Some(false),
            secret: None,
            regenerate_secret: true,
        },
        &mut rng,
    )
    .unwrap();
    assert_eq!(updated.users[1].remark, "Переименован");
    assert!(!updated.users[1].enabled);
    assert_ne!(updated.users[1].secret.expose_hex(), SYNTH_USER_B);

    assert!(matches!(
        update_user(&updated, "missing-id", &UpdateUserOptions::default(), &mut rng),
        Err(UserError::NotFound { .. })
    ));

    // B20: ротация секрета переносит основной секрет в legacy на 7 суток; отзыв немедленно очищает.
    let old_root = updated.secret.clone().unwrap();
    let rotated = rotate_secret(&updated, now, &mut rng).unwrap();
    assert_eq!(rotated.legacy_secret.as_ref(), Some(&old_root));
    assert_ne!(rotated.secret.as_ref(), Some(&old_root));
    assert_eq!(
        rotated.legacy_expires_at.as_deref(),
        Some(format_rfc3339_utc(now + DEFAULT_LEGACY_GRACE_SECS).as_str())
    );
    assert_eq!(rotated.active_secrets(now).len(), 2); // новый + legacy
    assert_eq!(
        rotated
            .active_secrets(now + DEFAULT_LEGACY_GRACE_SECS + 1)
            .len(),
        1
    ); // legacy истёк

    // Автоочистка просроченного legacy на следующем изменении (`B20`, `Q4`).
    let mut for_reconcile = rotated.clone();
    assert!(!reconcile_expired_legacy(&mut for_reconcile, now + 10));
    assert!(reconcile_expired_legacy(
        &mut for_reconcile,
        now + DEFAULT_LEGACY_GRACE_SECS + 1
    ));
    assert!(for_reconcile.legacy_secret.is_none());
    assert!(for_reconcile.legacy_expires_at.is_none());

    // Немедленный отзыв legacy.
    let revoked = revoke_legacy_secret(&rotated);
    assert!(revoked.legacy_secret.is_none());

    // B19: удаление владельца корневого секрета передаёт корень оставшемуся; удаление последнего очищает всё.
    let after_del_first = delete_user(&rotated, "default").unwrap();
    assert_eq!(after_del_first.users.len(), 1);
    assert_eq!(
        after_del_first.secret.as_ref(),
        Some(&after_del_first.users[0].secret)
    );

    let after_del_last = delete_user(&after_del_first, "u-2").unwrap();
    assert!(after_del_last.users.is_empty());
    assert!(after_del_last.secret.is_none());
    assert!(after_del_last.legacy_secret.is_none());
    assert!(after_del_last.legacy_expires_at.is_none());

    // B20: ротация при 0 пользователях возвращает NotFound и не воскрешает пользователя.
    assert!(matches!(
        rotate_secret(&after_del_last, now, &mut rng),
        Err(UserError::NotFound { .. })
    ));
}

// B23, B24: TestTgWebProxyHTTP_StatusHasNoSecretLinks, TestTgWebProxyHTTP_ConfigHasNoSecrets,
// TestGetStatus_DoesNotExposeWebProxySecrets, TestMaskSecret_OnlyTail + защита Debug.
#[test]
fn b23_b24_no_secret_leaks_in_status_config_or_debug() {
    let cfg = multi_user_fixture();
    let provider = FakeBridgeProvider;
    let runtime = RuntimeSnapshot {
        direct_online: true,
        raw_online: true,
        web_proxy_online: true,
        upstream_status: UpstreamHealthStatus::Ok,
        direct_wan_error: String::new(),
        stats: TrafficStats::default(),
    };

    let public_cfg = PublicConfig::from_config(&cfg);
    let status = TelegramStatus::from_snapshot(&cfg, &runtime, 1_700_000_000);
    let reveal = reveal_user_links(
        ExplicitRevealGrant::for_explicit_reveal_request(),
        &cfg,
        Some("u-a"),
        &provider,
        |_, _| true,
    )
    .unwrap();

    // Проверка, что фикстура действительно способна строить ссылки в reveal.
    assert!(reveal.web_proxies[0].tg_url.contains(SYNTH_USER_A));

    let cfg_json = serde_json::to_string(&public_cfg).unwrap();
    let status_json = serde_json::to_string(&status).unwrap();
    let cfg_debug = format!("{cfg:?}");
    let reveal_debug = format!("{reveal:?}");

    let forbidden = [
        SYNTH_MAIN,
        SYNTH_USER_A,
        SYNTH_USER_B,
        SYNTH_LEGACY,
        SYNTH_SOCKS_PASS,
        "fake-cap-",
    ];
    for (label, text) in [
        ("PublicConfig JSON", cfg_json.as_str()),
        ("TelegramStatus JSON", status_json.as_str()),
        ("TelegramConfig Debug", cfg_debug.as_str()),
        ("RevealResponse Debug", reveal_debug.as_str()),
    ] {
        for secret in forbidden {
            assert!(
                !text.contains(secret) && !text.to_ascii_lowercase().contains(&secret.to_ascii_lowercase()),
                "{label} утёк секрет {secret}: {text}"
            );
        }
    }

    for (label, json) in [
        ("PublicConfig JSON", cfg_json.as_str()),
        ("TelegramStatus JSON", status_json.as_str()),
    ] {
        for marker in ["tg://", "t.me/", "bridge=", "\"password\"", "\"tgUrl\"", "\"bridgeUrl\""] {
            assert!(
                !json.contains(marker),
                "{label} содержит запрещённый маркер {marker}: {json}"
            );
        }
        assert!(json.contains("\"passwordSet\":true"), "{label}: {json}");
    }

    // Метаданные эндпоинтов и маски присутствуют в статусе.
    assert_eq!(status.web_proxies.len(), 2);
    assert_eq!(status.web_proxies[0].id, "ep-cdn");
    assert_eq!(status.web_proxies[1].id, "ep-direct");
    assert_eq!(status.secret_masked, "********cdef");
    assert_eq!(status.legacy_secret_masked, "********3210");
    assert_eq!(status.users[0].secret_masked, "********d4d4");

    // B24: TestMaskSecret_OnlyTail.
    assert_eq!(mask_secret("00112233445566778899aabbccddeeff"), "********eeff");
    assert_eq!(mask_secret("12345678"), "********");
    assert_eq!(mask_secret("short"), "********");
    assert_eq!(mask_secret(""), "");
}

// B25, B26, B27, B28, B29: построение ссылок, сценарии, изоляция пользователя и rate-limit до выдачи.
#[test]
fn b25_b26_b27_b28_b29_reveal_scoping_links_and_rate_limit() {
    let provider = FakeBridgeProvider;
    let grant = ExplicitRevealGrant::for_explicit_reveal_request();
    let cfg = multi_user_fixture();

    // B27: явный u-a — только его секрет, без u-b и без legacy_secret.
    let rev_a = reveal_user_links(grant, &cfg, Some("u-a"), &provider, |_, _| true).unwrap();
    let raw_a = serde_json::to_string(&rev_a).unwrap();
    assert_eq!(rev_a.user_id, "u-a");
    assert_eq!(rev_a.users.len(), 1);
    assert!(!raw_a.contains(SYNTH_USER_B));
    assert!(!raw_a.contains(SYNTH_LEGACY));
    assert!(rev_a.mtproxy_url.contains(&format!("secret=ee{SYNTH_USER_A}")));

    // B27: выключенный u-b может быть явно раскрыт по user_id.
    let rev_b = reveal_user_links(grant, &cfg, Some("u-b"), &provider, |_, _| true).unwrap();
    let raw_b = serde_json::to_string(&rev_b).unwrap();
    assert_eq!(rev_b.user_id, "u-b");
    assert!(!raw_b.contains(SYNTH_USER_A));
    assert!(!raw_b.contains(SYNTH_LEGACY));

    // B28: неизвестный user_id → UserNotFound, без подстановки.
    for unknown in ["u-missing", "U-A", " u-a", "default"] {
        assert_eq!(
            reveal_user_links(grant, &cfg, Some(unknown), &provider, |_, _| true),
            Err(RevealError::UserNotFound)
        );
    }

    // B28: 0 пользователей + пустой user_id → пустой ответ без вызова лимитера.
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

    // B29: пустой и явный user_id указывают на одну квоту (id, revision); отказ лимитера ничего не раскрывает.
    let mut seen_default = (String::new(), String::new());
    let _ = reveal_user_links(grant, &cfg, None, &provider, |id, rev| {
        seen_default = (id.to_owned(), rev.to_owned());
        false
    });
    let mut seen_explicit = (String::new(), String::new());
    let limited_err = reveal_user_links(grant, &cfg, Some("u-a"), &provider, |id, rev| {
        seen_explicit = (id.to_owned(), rev.to_owned());
        false
    });
    assert_eq!(limited_err, Err(RevealError::RateLimited));
    assert_eq!(seen_default, seen_explicit);
    assert_eq!(seen_default.0, "u-a");
    assert!(!seen_default.1.contains(&SYNTH_USER_A[..8]));

    // B25: пустой tls_domain использует ya.ru (hex = 79612e7275); cdn_http скрывает MTProto и directHost.
    let mut empty_tls = cfg.clone();
    empty_tls.tls_domain.clear();
    let rev_tls = reveal_user_links(grant, &empty_tls, Some("u-a"), &provider, |_, _| true).unwrap();
    assert_eq!(
        rev_tls.mtproxy_secret,
        format!("ee{SYNTH_USER_A}79612e7275")
    );

    let mut cdn_cfg = cfg.clone();
    cdn_cfg.scenario = Scenario::CdnHttp;
    cdn_cfg.public_hostname = "first.example.com, second.example.com".to_owned();
    let rev_cdn = reveal_user_links(grant, &cdn_cfg, Some("u-a"), &provider, |_, _| true).unwrap();
    assert!(rev_cdn.mtproxy_secret.is_empty());
    assert!(rev_cdn.mtproxy_url.is_empty());
    assert!(rev_cdn.mtproxy_tme_url.is_empty());
    assert!(rev_cdn.direct_host.is_empty());
    assert_eq!(
        rev_cdn.tg_url,
        format!("tg://webproxy?server=first.example.com&secret={SYNTH_USER_A}")
    );

    // B26: direct_fake_tls скрывает веб-ссылки; первый выключенный пользователь пропускается.
    let mut direct_cfg = cfg.clone();
    direct_cfg.scenario = Scenario::DirectFakeTls;
    direct_cfg.users[0].enabled = false;
    direct_cfg.users[1].enabled = true;
    let rev_dir = reveal_user_links(grant, &direct_cfg, None, &provider, |_, _| true).unwrap();
    assert_eq!(rev_dir.user_id, "u-b");
    assert!(rev_dir.tg_url.is_empty());
    assert!(rev_dir.web_proxies.is_empty());
}

// B41, B79, B85, B93: статистика, 13 метрик tproxy, разделение прав и заявки ingress ядра.
#[test]
fn b41_b79_b85_stats_capabilities_and_ingress_claims() {
    // B41: счётчик соединений MTProto не уходит ниже 0 и обнуляется при остановке.
    let mut mtg_stats = MtProtoStats::default();
    mtg_stats.on_disconnect();
    assert_eq!(mtg_stats.connected_count, 0);
    mtg_stats.on_connect();
    mtg_stats.on_connect();
    mtg_stats.on_disconnect();
    assert_eq!(mtg_stats.connected_count, 1);
    mtg_stats.reset_on_stop();
    assert_eq!(mtg_stats.connected_count, 0);

    // B79: 13 счётчиков веб-прокси.
    let m = TproxyMetricsSnapshot {
        sessions_live: 2,
        streams_live: 5,
        backend_dials_in_flight: 1,
        pending_bytes: 4096,
        pending_items: 12,
        sessions_created_total: 10,
        sessions_closed_total: 8,
        streams_opened_total: 30,
        streams_rejected_total: 1,
        backend_dial_failures_total: 2,
        bytes_up_total: 1024,
        bytes_down_total: 2048,
        limit_hits_total: 3,
    };
    let text = m.render_metrics_text();
    assert_eq!(text.lines().count(), 13);
    assert!(text.contains("tproxy_sessions_live 2\n"));
    assert!(text.contains("tproxy_bytes_up_total 1024\n"));
    assert!(text.contains("tproxy_limit_hits_total 3\n"));

    // B85: права только tunnels.read + ndms.read (без ndms.write).
    assert_eq!(
        required_core_capabilities(),
        &[ModuleCapability::TunnelsRead, ModuleCapability::NdmsRead]
    );
    assert!(!security_policy_for(OperationKind::ReadStatus).may_disclose_secret);
    assert!(!security_policy_for(OperationKind::ReadConfig).may_disclose_secret);
    assert!(!security_policy_for(OperationKind::AdminMutation).may_disclose_secret);
    assert!(security_policy_for(OperationKind::ExplicitReveal).may_disclose_secret);
    assert!(security_policy_for(OperationKind::ExplicitReveal).require_no_store_and_rate_limit);

    // B85, B93: заявки маршрутов формируются только для включённых веб-эндпоинтов.
    let mut cfg = multi_user_fixture();
    cfg.endpoints[0].base_path = "tg-relay".to_owned();
    let claims = desired_ingress_route_claims(&cfg);
    assert_eq!(claims.len(), 2);
    assert_eq!(claims[0].host, "cdn.example.test");
    assert_eq!(claims[0].path_prefix, "/tg-relay/");
    assert_eq!(claims[1].host, "direct.example.test");
    assert_eq!(claims[1].path_prefix, "/");
}

// B20, B23, B56: RFC3339-время, base64url-секреты профилей и защита Debug всех внутренних структур.
#[test]
fn b20_b23_b56_rfc3339_tproxy_base64url_and_all_debug_redactions() {
    // RFC3339: эпоха, високосный день, смещение, невалидная дата.
    assert_eq!(format_rfc3339_utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(parse_rfc3339_utc("1970-01-01T00:00:00Z"), Some(0));
    let leap = parse_rfc3339_utc("2024-02-29T12:34:56Z").unwrap();
    assert_eq!(format_rfc3339_utc(leap), "2024-02-29T12:34:56Z");
    assert_eq!(
        parse_rfc3339_utc("2024-02-29T15:34:56+03:00"),
        Some(leap)
    );
    assert_eq!(parse_rfc3339_utc("2023-02-29T00:00:00Z"), None);

    // B56: 16-байтный и dd+16-байтный секрет в base64url (с дополнением и без) + отклонение неверного префикса.
    // 16 байт [0x00..=0x0f] в base64url: AAECAwQFBgcICQoLDA0ODw / AAECAwQFBgcICQoLDA0ODw==
    assert_eq!(
        validate_tproxy_profile_secret("AAECAwQFBgcICQoLDA0ODw").unwrap(),
        16
    );
    assert_eq!(
        validate_tproxy_profile_secret("AAECAwQFBgcICQoLDA0ODw==").unwrap(),
        16
    );
    // 17 байт: 0xdd + 16 байт -> hex и base64url
    assert_eq!(
        validate_tproxy_profile_secret("dd000102030405060708090a0b0c0d0e0f").unwrap(),
        17
    );
    assert_eq!(
        validate_tproxy_profile_secret("3QABAgMEBQYHCAkKCwwNDg8").unwrap(),
        17
    );
    // 17 байт с неверным префиксом 0xee отклоняются.
    assert!(validate_tproxy_profile_secret("ee000102030405060708090a0b0c0d0e0f").is_err());

    // Проверка Debug для ConfigPatch, UpdateUserOptions, RenderedMtProtoConfig и RenderedProfilesDocument.
    let cfg = multi_user_fixture();
    let patch = ConfigPatch {
        secret: Some(SYNTH_USER_A.to_owned()),
        upstreams: Some(cfg.upstreams.clone()),
        ..ConfigPatch::default()
    };
    let opts = UpdateUserOptions {
        secret: Some(SYNTH_USER_B.to_owned()),
        ..UpdateUserOptions::default()
    };
    let dummy = MtProtoSecret::from_bytes([0x42; 16]);
    let rendered_mtg = render_mtproto_config(&cfg, &dummy, 1_700_000_000).unwrap();
    let rendered_prof =
        render_endpoint_profiles(&cfg.endpoints[0], &cfg, &dummy, 1_700_000_000).unwrap();

    for (label, dbg) in [
        ("ConfigPatch", format!("{patch:?}")),
        ("UpdateUserOptions", format!("{opts:?}")),
        ("RenderedMtProtoConfig", format!("{rendered_mtg:?}")),
        ("RenderedProfilesDocument", format!("{rendered_prof:?}")),
    ] {
        for secret in [SYNTH_USER_A, SYNTH_USER_B, SYNTH_LEGACY, SYNTH_SOCKS_PASS] {
            assert!(!dbg.contains(secret), "{label} Debug утёк секрет {secret}: {dbg}");
        }
    }
}
