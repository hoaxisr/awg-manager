//! Проверка побитового совпадения вычислений оригинального Go-эталона и Rust-реализации
//! `awgm-mod-freevpn` на одинаковых детерминированных входных данных.
//!
//! Эталонные значения получены офлайн-запуском Windows Go (`GOPROXY=off`, `GOTOOLCHAIN=local`)

use std::net::IpAddr;

use awgm_mod_freevpn::autopilot::parse_trace;
use awgm_mod_freevpn::proton::{
    ProtonLogicalEntry, ProtonLogicalServer, ProtonServer, derive_proton_keys,
    filter_free_servers, parse_proton_conf,
};
use awgm_mod_freevpn::scanner::{Hit, sort_hits};
use awgm_mod_freevpn::warp::{
    AwgParams, CloudflareApiError, ConfOptions, Protocol, WARP_PEER_PUBLIC_KEY,
    build_conf_with_options, cps_to_raw, derive_warp_tunnel_name, is_disallowed_relay_ip,
    normalize_content_padding, normalize_relay_base_url, normalize_tunnel_ipv4,
    parse_account_import, parse_registration_response_with_patch, public_key_of,
    redact_url_credentials,
};

#[test]
fn go_parity_warpscout_and_proton_vectors() {
    // 1. PublicKeyOf (X25519 от детерминированного ключа 0x01..=0x20).
    let priv_b64 = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";
    let peer_b64 = "gIGCg4SFhoeIiYqLjI2Oj5CRkpOUlZaXmJmam5ydnp8=";
    let go_pub_b64 = "B6N8vBQgk8i3VdwbEOhstCY3StFqqFPtC9/AsrhtHHw=";
    assert_eq!(public_key_of(priv_b64).expect("public_key_of"), go_pub_b64);

    // 2. ParseAccountImport (JSON, TOML, .conf).
    let json_import = format!(
        r#"{{
            "private_key": "{priv_b64}",
            "device_id": "dev-parity-01",
            "access_token": "tok-parity-01",
            "license_key": "LIC-PARITY-01",
            "account_type": "unlimited",
            "client_id": "AQID",
            "addresses": {{"v4": "172.16.0.2/32", "v6": "2606:4700:110:8a36::2/128"}},
            "peer_public_key": "{peer_b64}"
        }}"#
    );
    let acc_json = parse_account_import(&json_import, 0).expect("JSON import");
    assert_eq!(acc_json.id, "dev-parity-01");
    assert_eq!(acc_json.public_key, go_pub_b64);
    assert_eq!(acc_json.address_v4, "172.16.0.2");
    assert_eq!(acc_json.reserved(), [1, 2, 3]);
    assert!(acc_json.warp_plus);

    let toml_import = format!(
        "device_id = \"dev-toml-02\"\naccess_token = \"tok-toml-02\"\nprivate_key = \"{priv_b64}\"\nlicense_key = \"LIC-TOML-02\"\n"
    );
    let acc_toml = parse_account_import(&toml_import, 0).expect("TOML import");
    assert_eq!(acc_toml.id, "dev-toml-02");
    assert_eq!(acc_toml.public_key, go_pub_b64);
    assert_eq!(acc_toml.address_v4, "172.16.0.2");

    let conf_import = format!(
        "[Interface]\nPrivateKey = {priv_b64}\nAddress = 172.16.0.9/32, 2606:4700:110::9/128\nJc = 4\n[Peer]\nPublicKey = {peer_b64}\nEndpoint = 162.159.192.1:2408\n"
    );
    let acc_conf = parse_account_import(&conf_import, 0).expect("conf import");
    assert_eq!(acc_conf.public_key, go_pub_b64);
    assert_eq!(acc_conf.address_v4, "172.16.0.9");
    assert_eq!(acc_conf.address_v6, "2606:4700:110::9/128");

    // 3. NormalizeTunnelIPv4 и NormalizeContentPadding.
    assert_eq!(normalize_tunnel_ipv4("172.16.0.2/32").unwrap(), "172.16.0.2");
    assert_eq!(normalize_tunnel_ipv4("10.2.0.2").unwrap(), "10.2.0.2");
    assert_eq!(
        normalize_tunnel_ipv4("192.168.10.5/24").unwrap(),
        "192.168.10.5/24"
    );
    assert!(normalize_tunnel_ipv4("127.0.0.1/32").is_err());

    assert_eq!(normalize_content_padding("10-100").unwrap(), "10-100");
    assert_eq!(normalize_content_padding("0").unwrap(), "0");
    assert_eq!(
        normalize_content_padding(" 25 - 65535 ").unwrap(),
        "25-65535"
    );
    assert!(normalize_content_padding("100-10").is_err());

    // 4. NormalizeRelayBaseURL, RedactURLCredentials, IsDisallowedRelayIP.
    assert_eq!(
        normalize_relay_base_url("https://relay.example.com:8443/api/").unwrap(),
        "https://relay.example.com:8443/api/v0a4005"
    );
    assert!(normalize_relay_base_url("http://relay.example.com").is_err());
    assert_eq!(
        redact_url_credentials("socks5://user:secret@proxy.example:1080/path?k=v"),
        "socks5://user:xxxxx@proxy.example:1080/path?k=v"
    );
    for (ip_str, expected) in [
        ("10.0.0.1", true),
        ("100.64.0.1", true),
        ("127.0.0.1", true),
        ("162.159.192.1", false),
        ("169.254.169.254", true),
        ("8.8.8.8", false),
        ("::1", true),
        ("fc00::1", true),
    ] {
        let ip: IpAddr = ip_str.parse().unwrap();
        assert_eq!(
            is_disallowed_relay_ip(ip),
            expected,
            "disallowed ip mismatch for {ip_str}"
        );
    }

    // 5. DeriveWarpTunnelName.
    assert_eq!(
        derive_warp_tunnel_name("WARP", "ams"),
        Some("WARP AMS".to_owned())
    );
    assert_eq!(
        derive_warp_tunnel_name("WARP-in-WARP HEL 2", "FRA"),
        Some("WARP-in-WARP FRA 2".to_owned())
    );
    assert_eq!(derive_warp_tunnel_name("WARP Mom", "AMS"), None);
    assert_eq!(derive_warp_tunnel_name("WARP", "DNS"), None);

    // 6. BuildConfWithOptions (побайтовое совпадение для AWG 3.0+3.1 и обычного WG).
    let awg = AwgParams {
        jc: 4,
        jmin: 40,
        jmax: 70,
        i1: "<b 0xdeadbeef><c>".to_owned(),
        content_padding: "10-100".to_owned(),
        timing_jitter: true,
        ..AwgParams::default()
    };
    let go_conf_full = "[Interface]\nPrivateKey = AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=\nAddress = 172.16.0.2/32\nDNS = 1.1.1.1, 1.0.0.1\nMTU = 1280\nJc = 4\nJmin = 40\nJmax = 70\nS1 = 0\nS2 = 0\nH1 = 1\nH2 = 2\nH3 = 3\nH4 = 4\nI1 = <b 0xdeadbeef><c>\nContentPaddingAddition = 10-100\nRekeyAfterTime = 100-120\nRekeyTimeout = 3-7\nRejectAfterTime = 150-180\nKeepaliveTimeout = 5-15\nMaxHandshakeAttempts = 15-20\n\n[Peer]\nPublicKey = gIGCg4SFhoeIiYqLjI2Oj5CRkpOUlZaXmJmam5ydnp8=\nAllowedIPs = 0.0.0.0/0\nEndpoint = 162.159.192.1:2408\nPersistentKeepalive = 25-35\n";
    assert_eq!(
        build_conf_with_options(
            &acc_json,
            &awg,
            Protocol::Awg,
            "162.159.192.1:2408",
            ConfOptions {
                mtu: 1280,
                include_awg3: true,
                include_awg31: true,
                range_keepalive: true,
            },
        ),
        go_conf_full
    );

    let go_conf_wg = "[Interface]\nPrivateKey = AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=\nAddress = 172.16.0.2/32\nDNS = 1.1.1.1, 1.0.0.1\nMTU = 1220\n\n[Peer]\nPublicKey = gIGCg4SFhoeIiYqLjI2Oj5CRkpOUlZaXmJmam5ydnp8=\nAllowedIPs = 0.0.0.0/0\nEndpoint = 162.159.192.1:2408\nPersistentKeepalive = 25\n";
    assert_eq!(
        build_conf_with_options(
            &acc_json,
            &awg,
            Protocol::Wg,
            "162.159.192.1:2408",
            ConfOptions {
                mtu: 1220,
                include_awg3: false,
                include_awg31: false,
                range_keepalive: false,
            },
        ),
        go_conf_wg
    );

    // 7. CPSToRaw (детерминированные теги <b> и <c>).
    let cps = cps_to_raw("<b 0xdeadbeef><c><b 0x0102>", 0, |_| {}).expect("cps_to_raw");
    let cps_hex: String = cps.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(cps_hex, "deadbeef000000000102");

    // 8. ParseTrace.
    let trace = parse_trace(
        "fl=29f123\nh=www.cloudflare.com\nip=198.51.100.7\nts=1700000000.123\nvisit_scheme=https\nuag=curl\ncolo=AMS\nsliver=none\nhttp=http/2\nloc=NL\ntls=TLSv1.3\nsni=plaintext\nwarp=plus\ngateway=off\n",
    );
    assert_eq!(trace.colo, "AMS");
    assert_eq!(trace.loc, "NL");
    assert_eq!(trace.warp, "plus");
    assert_eq!(trace.ip, "198.51.100.7");

    // 9. protonKeys (RFC 8032 SHA-512 + clamping -> X25519 + Ed25519 SPKI PEM).
    let mut seed = [0u8; 32];
    for (i, b) in seed.iter_mut().enumerate() {
        *b = 0x11 + (i as u8);
    }
    let pkeys = derive_proton_keys(&seed).expect("derive_proton_keys");
    assert_eq!(
        pkeys.wg_private_key,
        "cEaZ3IAGdHMG67W4Q4O4hQVvkzXRh5CsgsqhMr3n4Us="
    );
    assert_eq!(
        pkeys.wg_public_key,
        "wjF5McRvhS+PonQUvcs4QnvA9kQD/JFiWXCuXpC7TEc="
    );
    assert_eq!(
        pkeys.cert_public_pem,
        "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA7VSln7GsOlEjk1E2KUG4aOhaYOPXskhdgogh3Hppwnk=\n-----END PUBLIC KEY-----\n"
    );

    // 10. parseProtonConf.
    let proton_conf_raw = format!(
        "[Interface]\nPrivateKey = {}\nAddress = 10.2.0.2/32\nDNS = 10.2.0.1\n\n[Peer]\n# NL-FREE#149\nPublicKey = {peer_b64}\nAllowedIPs = 0.0.0.0/0\nEndpoint = 198.51.100.42:51820\n",
        pkeys.wg_private_key
    );
    let (p_priv, p_srv) = parse_proton_conf(&proton_conf_raw).expect("parse_proton_conf");
    assert_eq!(p_priv, "cEaZ3IAGdHMG67W4Q4O4hQVvkzXRh5CsgsqhMr3n4Us=");
    assert_eq!(
        p_srv,
        ProtonServer {
            name: "NL-FREE#149".to_owned(),
            country: "NL".to_owned(),
            city: String::new(),
            load: 0,
            endpoint: "198.51.100.42:51820".to_owned(),
            public_key: peer_b64.to_owned(),
            ping_ms: 0,
        }
    );

    // 11. freeServers.
    let logicals = vec![
        ProtonLogicalServer {
            name: "NL-FREE#20".to_owned(),
            exit_country: "nl".to_owned(),
            city: "Amsterdam".to_owned(),
            tier: 0,
            status: 1,
            load: 55,
            servers: vec![ProtonLogicalEntry {
                entry_ip: "198.51.100.20".to_owned(),
                x25519_public_key: peer_b64.to_owned(),
                status: 1,
            }],
        },
        ProtonLogicalServer {
            name: "US-PAID#1".to_owned(),
            exit_country: "us".to_owned(),
            city: "NYC".to_owned(),
            tier: 2,
            status: 1,
            load: 5,
            servers: vec![ProtonLogicalEntry {
                entry_ip: "198.51.100.21".to_owned(),
                x25519_public_key: peer_b64.to_owned(),
                status: 1,
            }],
        },
        ProtonLogicalServer {
            name: "JP-FREE#3".to_owned(),
            exit_country: "jp".to_owned(),
            city: "Tokyo".to_owned(),
            tier: 0,
            status: 1,
            load: 12,
            servers: vec![
                ProtonLogicalEntry {
                    entry_ip: "10.0.0.1".to_owned(),
                    x25519_public_key: peer_b64.to_owned(),
                    status: 1,
                },
                ProtonLogicalEntry {
                    entry_ip: "198.51.100.30".to_owned(),
                    x25519_public_key: peer_b64.to_owned(),
                    status: 1,
                },
            ],
        },
    ];
    let free = filter_free_servers(&logicals);
    assert_eq!(free.len(), 2);
    assert_eq!(free[0].name, "JP-FREE#3");
    assert_eq!(free[0].country, "JP");
    assert_eq!(free[0].endpoint, "198.51.100.30:51820");
    assert_eq!(free[1].name, "NL-FREE#20");
    assert_eq!(free[1].country, "NL");
    assert_eq!(free[1].endpoint, "198.51.100.20:51820");

    // 12. sortHits.
    let mut hits = vec![
        Hit {
            awg: None,
            endpoint: "162.159.192.3:2408".to_owned(),
            handshake_ms: 12,
            ping_ms: 40,
            colo: "FRA".to_owned(),
            loc: "DE".to_owned(),
            warp: "on".to_owned(),
            tg_ok: false,
        },
        Hit {
            awg: None,
            endpoint: "162.159.192.1:2408".to_owned(),
            handshake_ms: 15,
            ping_ms: 0,
            colo: "AMS".to_owned(),
            loc: "NL".to_owned(),
            warp: "on".to_owned(),
            tg_ok: false,
        },
        Hit {
            awg: None,
            endpoint: "162.159.192.2:2408".to_owned(),
            handshake_ms: 30,
            ping_ms: 25,
            colo: "HEL".to_owned(),
            loc: "FI".to_owned(),
            warp: "plus".to_owned(),
            tg_ok: false,
        },
        Hit {
            awg: None,
            endpoint: "162.159.192.4:2408".to_owned(),
            handshake_ms: 10,
            ping_ms: 25,
            colo: "AMS".to_owned(),
            loc: "NL".to_owned(),
            warp: "on".to_owned(),
            tg_ok: false,
        },
    ];
    sort_hits(&mut hits);
    let order: Vec<&str> = hits.iter().map(|h| h.endpoint.as_str()).collect();
    assert_eq!(
        order,
        vec![
            "162.159.192.4:2408",
            "162.159.192.2:2408",
            "162.159.192.3:2408",
            "162.159.192.1:2408",
        ]
    );
}

#[test]
fn go_parity_warp_import_export_and_account_vectors() {
    let priv_b64 = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";
    let go_pub_b64 = "B6N8vBQgk8i3VdwbEOhstCY3StFqqFPtC9/AsrhtHHw=";

    // 1. Go import_test.go: raw Cloudflare /reg JSON с quota и nested config.
    let cf_reg_json = format!(
        r#"{{
            "id": "cf-reg-1",
            "token": "cf-tok-1",
            "private_key": "{priv_b64}",
            "public_key": "{go_pub_b64}",
            "account": {{"account_type": "limited", "warp_plus": true, "quota": 1000000, "license": "lic-123"}},
            "config": {{
                "client_id": "BAUG",
                "peers": [{{"public_key": "{WARP_PEER_PUBLIC_KEY}"}}],
                "interface": {{"addresses": {{"v4": "172.16.0.9/32", "v6": "2606:4700:110::9/128"}}}}
            }}
        }}"#
    );
    let cf_acc = parse_account_import(&cf_reg_json, 0).expect("cf reg import");
    assert!(cf_acc.has_token);
    assert!(cf_acc.warp_plus);
    assert_eq!(cf_acc.license, "lic-123");
    assert_eq!(cf_acc.address_v4, "172.16.0.9");
    assert_eq!(cf_acc.address_v6, "2606:4700:110::9/128");
    assert_eq!(cf_acc.client_id, "BAUG");
    assert_eq!(cf_acc.reserved(), [4, 5, 6]);

    // 2. Go import_test.go: camelCase JSON с reserved и без токена.
    let camel_json = format!(
        r#"{{"privateKey":"{priv_b64}","addressV4":"172.16.0.8","reserved":[1,2,3],"warpPlus":true}}"#
    );
    let camel_acc = parse_account_import(&camel_json, 0).expect("camelCase import");
    assert!(!camel_acc.has_token);
    assert!(camel_acc.token.is_empty());
    assert!(camel_acc.id.starts_with("imported-"));
    assert_eq!(camel_acc.reserved(), [1, 2, 3]);
    assert!(camel_acc.warp_plus);

    // 3. Go import.go (unquoteTOMLValue): кавычки снимаются только если стоят с обоих краёв;
    // хвостовой `# comment` после закавыченного device_id оставляет кавычки и отклоняется (400).
    let toml_quoted_comment = format!(
        "device_id = 'dev-1' # comment\naccess_token = 'wgcf-tok-1'\nprivate_key = '{priv_b64}'\n"
    );
    assert_eq!(
        parse_account_import(&toml_quoted_comment, 0)
            .expect_err("quoted TOML device_id with trailing comment must fail as in Go")
            .http_status(),
        400
    );

    // Валидный wgcf-account.toml (без хвостового комментария после кавычек, и с канонизацией IPv6).
    let toml_valid = format!(
        "device_id = 'wgcf-dev-1'\naccess_token = 'wgcf-tok-1'\nprivate_key = '{priv_b64}'\nlicense_key = abcd-1234 # plus\naddress_v6 = '2606:4700:110:0::9/128'\n"
    );
    let toml_acc = parse_account_import(&toml_valid, 0).expect("valid toml import");
    assert_eq!(toml_acc.id, "wgcf-dev-1");
    assert_eq!(toml_acc.license, "abcd-1234");
    assert_eq!(toml_acc.address_v6, "2606:4700:110::9/128");

    // 3b. Go import.go: JSON `account` с `quota: null` и `premium_data: null` трактуется как 0
    // с сохранением остальных полей `account` (`account_type`, `warp_plus`, `license`).
    let null_quota_plus = format!(
        r#"{{
            "id": "dev-null-1",
            "token": "tok-null-1",
            "private_key": "{priv_b64}",
            "account": {{
                "account_type": "unlimited",
                "warp_plus": true,
                "license": "lic-null-quota",
                "quota": null,
                "premium_data": null
            }}
        }}"#
    );
    let null_plus_acc =
        parse_account_import(&null_quota_plus, 0).expect("import with null quota (unlimited)");
    assert_eq!(null_plus_acc.account_type, "unlimited");
    assert!(null_plus_acc.warp_plus);
    assert_eq!(null_plus_acc.license, "lic-null-quota");

    let null_quota_free = format!(
        r#"{{
            "id": "dev-null-2",
            "token": "tok-null-2",
            "private_key": "{priv_b64}",
            "account": {{
                "account_type": "free",
                "warp_plus": true,
                "quota": null,
                "premium_data": null
            }}
        }}"#
    );
    let null_free_acc =
        parse_account_import(&null_quota_free, 0).expect("import with null quota (free)");
    assert_eq!(null_free_acc.account_type, "free");
    assert!(!null_free_acc.warp_plus);

    // 4. Go conf.go: строгая проверка CIDR без ведущих нулей и знака '+'.
    for bad_cidr in [
        "172.16.0.2/+32",
        "172.16.0.2/08",
        "172.16.0.2/032",
        "172.16.0.2/0",
        "172.16.0.2/33",
    ] {
        assert!(
            normalize_tunnel_ipv4(bad_cidr).is_err(),
            "некорректный CIDR принят: {bad_cidr}"
        );
    }

    // 5. Go account.go (TestRegisterAccount_V0a4005FlowAndWarpPlusSemantics):
    // двухшаговый POST /reg (warp_enabled=false, quota: null) + PATCH /reg/{id}.
    let post_reg = format!(
        r#"{{
            "id": "dev-1",
            "token": "tok-1",
            "warp_enabled": false,
            "account": {{"account_type": "free", "warp_plus": true, "quota": null, "premium_data": null}},
            "config": {{
                "client_id": "AQID",
                "peers": [{{"public_key": "{WARP_PEER_PUBLIC_KEY}"}}],
                "interface": {{"addresses": {{"v4": "172.16.0.2", "v6": "2606:4700:110::2"}}}}
            }}
        }}"#
    );
    let patch_resp = br#"{"id":"dev-1","warp_enabled":true}"#;
    let (v0a_acc, needs_patch) = parse_registration_response_with_patch(
        post_reg.as_bytes(),
        Some(patch_resp),
        priv_b64,
        go_pub_b64,
        1_700_000_000,
    )
    .expect("two-step reg");
    assert!(needs_patch);
    assert_eq!(v0a_acc.id, "dev-1");
    assert!(!v0a_acc.warp_plus);
    assert_eq!(v0a_acc.address_v4, "172.16.0.2");
    assert_eq!(v0a_acc.reserved(), [1, 2, 3]);

    // 6. Go account.go: shouldRetryFallback & isAccountNotFound.
    assert!(!CloudflareApiError::from_response(302, b"", false).should_retry_fallback());
    assert!(!CloudflareApiError::from_response(400, b"", false).should_retry_fallback());
    assert!(!CloudflareApiError::from_response(401, b"", false).should_retry_fallback());
    let err_404 = CloudflareApiError::from_response(404, b"not found", false);
    assert!(err_404.is_not_found());
    assert!(!err_404.should_retry_fallback());
    assert!(
        !CloudflareApiError::from_response(
            403,
            br#"{"errors":[{"code":1014,"message":"Too many connected devices"}]}"#,
            true,
        )
        .should_retry_fallback()
    );
    assert!(CloudflareApiError::from_response(403, b"waf", false).should_retry_fallback());
    assert!(CloudflareApiError::from_response(429, b"slow down", false).should_retry_fallback());
    assert!(CloudflareApiError::from_response(503, b"unavailable", false).should_retry_fallback());

    // 7. Go conf.go (TestBuildConfWithOptions_AWG31FlagsAndKernelGating): `= on`, никогда `= true`.
    let awg31 = AwgParams {
        jc: 5,
        jmin: 20,
        jmax: 80,
        i1: "<b 0x0102>".to_owned(),
        timing_jitter: true,
        content_padding: "10-100".to_owned(),
        random_trailers: true,
        disable_cookies: true,
        ..AwgParams::default()
    };
    let on_conf = build_conf_with_options(
        &v0a_acc,
        &awg31,
        Protocol::Awg,
        "162.159.192.1:2408",
        ConfOptions {
            mtu: 1280,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: true,
        },
    );
    assert!(on_conf.contains("RandomTrailers = on\n"));
    assert!(on_conf.contains("DisableCookies = on\n"));
    assert!(!on_conf.contains("= true"));
    assert!(!on_conf.contains("HeaderProtectionKey"));

    let off_awg31 = build_conf_with_options(
        &v0a_acc,
        &awg31,
        Protocol::Awg,
        "162.159.192.1:2408",
        ConfOptions {
            mtu: 1280,
            include_awg3: true,
            include_awg31: false,
            range_keepalive: false,
        },
    );
    assert!(!off_awg31.contains("RandomTrailers"));
    assert!(!off_awg31.contains("DisableCookies"));
    assert!(off_awg31.contains("PersistentKeepalive = 25\n"));
}
