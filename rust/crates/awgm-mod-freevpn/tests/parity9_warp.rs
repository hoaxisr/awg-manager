//! Парные офлайн-тесты функционального паритета Go/Rust для подсистемы WARP (parity9):
//! регистрация и двухшаговый PATCH, классификация ошибок и fallback, политика relay/IP,
//! нормализация конфигурации, валидация endpoint/CPS/override_awg, порядок кандидатов и
//! параметры сканера, владение ключами, адаптивный подбор маски, find-junk и экспорт/цели.
//!
//! Зеркальный файл на стороне Go: `internal/warpscout/parity9_warp_test.go`.

use std::net::IpAddr;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;

use awgm_mod_freevpn::error::FreeVpnError;
use awgm_mod_freevpn::scanner::{
    ADAPTIVE_CANDIDATES, DEFAULT_PORTS, DEFAULT_PREFIXES, EngineAwg, SCANNER_BIN_REL,
    EngineEvent, FindJunkCoordinator, FindJunkRequest, Hit, JunkAttempt, LimitedStderr,
    MAX_ENGINE_STDERR_BYTES, ScanRequest, adaptive_budget_ms, better_junk_attempt,
    build_scan_params, find_junk_deadline_ms, is_usable_junk_attempt, merge_preserved_awg3,
    normalize_find_junk_request, parse_engine_event_line, preserve_awg3_flags,
    resolve_find_junk_domains, resolve_scan_iface, run_adaptive_search,
    select_scan_account_for_route, sort_hits,
};
use awgm_mod_freevpn::store::ModuleData;
use awgm_mod_freevpn::warp::{
    API_BASE_ALT, API_BASE_PRIMARY, AccountMeta, ApplyRequest, AwgParams, CloudflareApiError,
    DEFAULT_TUNNEL_IPV4, ExportRequest, Filters, FreeVpnConfig, LicenseWarning, ObfuscationSource,
    Profile, ProfileMode, Protocol, ProviderKind, RegisterRequest, SwapOptions, TargetMode,
    TokenOrigin, TunnelAccount, TunnelDirectory, TunnelKeyRef, TunnelRef, WARP_PEER_PUBLIC_KEY,
    WarpAccount,
    WarpApiClient, WarpService, alt_api_base_for, apply_license_meta, bare_ip_host, cps_to_raw,
    derive_warp_tunnel_name, endpoint_host, endpoint_ipv4, ensure_signature, fit_signature,
    is_disallowed_ip,
    is_disallowed_relay_ip, is_disallowed_relay_literal_ip, is_invalid_license_error,
    is_license_device_limit_error, key_owners_in_list, list_targets, may_interrupt_owners,
    normalize_awg_params, normalize_config, normalize_filters, normalize_relay_base_url,
    parse_cf_api_error, parse_registration_response, parse_registration_response_with_patch,
    pick_non_colliding_ipv4, public_key_of, redact_url_credentials, sanitize_iface_name,
    sanitize_proxy_error, should_carry_license, should_send_existing_token, valid_endpoint,
    validate_override_awg,
};

const P9WARP_SYNTH_TOKEN_A: &str = "tok-p9warp-alpha-1001";
const P9WARP_SYNTH_TOKEN_B: &str = "tok-p9warp-beta-2002";
const P9WARP_SYNTH_LICENSE_A: &str = "lic-p9warp-paid-3003";
const P9WARP_SYNTH_LICENSE_B: &str = "lic-p9warp-free-4004";
const P9WARP_SYNTH_PROXY_PWD: &str = "s3cr3tP9WarpPass";
const P9WARP_SYNTH_PROXY_ENC_PWD: &str = "p%40ss%2399";
const P9WARP_SYNTH_PROXY_DEC_PWD: &str = "p@ss#99";
const P9WARP_ENDPOINT_A: &str = "162.159.192.10:2408";
const P9WARP_ENDPOINT_B: &str = "188.114.96.20:4500";
const P9WARP_NOW_UNIX: i64 = 1_700_000_000;
const P9WARP_NESTED_SIG_MAX: usize = 1200;

fn p9warp_key_b64(b: u8) -> String {
    B64_STD.encode([b; 32])
}

fn p9warp_bytes_b64(raw: &[u8]) -> String {
    B64_STD.encode(raw)
}

fn p9warp_must_pub_key(priv_key: &str) -> String {
    public_key_of(priv_key).expect("public_key_of for synthetic key")
}

fn p9warp_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn p9warp_assert_no_secret(label: &str, text: &str, secrets: &[&str]) {
    for (idx, secret) in secrets.iter().enumerate() {
        assert!(
            secret.is_empty() || !text.contains(secret),
            "{label}: output leaked synthetic secret #{}",
            idx + 1,
        );
    }
}

fn p9warp_meta(account_type: &str, warp_plus: bool, quota: i64, premium_data: i64) -> AccountMeta {
    AccountMeta {
        account_type: account_type.to_owned(),
        warp_plus,
        license: String::new(),
        quota,
        premium_data,
    }
}

fn p9warp_zero_awg() -> AwgParams {
    AwgParams {
        signature_profile: String::new(),
        signature_host_preset: String::new(),
        signature_domain: String::new(),
        generated_domain: String::new(),
        jc: 0,
        jmin: 0,
        jmax: 0,
        i1: String::new(),
        i2: String::new(),
        i3: String::new(),
        i4: String::new(),
        i5: String::new(),
        timing_jitter: false,
        content_padding: String::new(),
        random_trailers: false,
        disable_cookies: false,
    }
}

fn p9warp_make_account(id: &str, token: &str, priv_byte: u8) -> WarpAccount {
    let priv_key = p9warp_key_b64(priv_byte);
    let pub_key = p9warp_must_pub_key(&priv_key);
    let has_token = !id.is_empty() && !token.is_empty();
    WarpAccount {
        id: id.to_owned(),
        token: token.to_owned(),
        private_key: priv_key,
        public_key: pub_key,
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        address_v4: DEFAULT_TUNNEL_IPV4.to_owned(),
        address_v6: String::new(),
        client_id: p9warp_bytes_b64(&[1, 2, 3]),
        account_type: "free".to_owned(),
        warp_plus: false,
        license_unverified: false,
        has_token,
        imported: false,
        license: String::new(),
        created_at_unix: P9WARP_NOW_UNIX,
        token_origin: if has_token {
            TokenOrigin::Official
        } else {
            TokenOrigin::Unknown
        },
        api_route: None,
    }
}

#[derive(Default)]
struct P9WarpFakeDir {
    tunnels: Vec<TunnelRef>,
    list_error: Option<String>,
}

impl TunnelDirectory for P9WarpFakeDir {
    fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
        if let Some(msg) = &self.list_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        Ok(self.tunnels.clone())
    }

    fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
        if let Some(msg) = &self.list_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        Ok(self
            .tunnels
            .iter()
            .map(|t| TunnelKeyRef {
                mode: t.mode,
                id: t.id.clone(),
                name: t.name.clone(),
                local_public_key: t.local_public_key.clone(),
                protected: t.protected,
            })
            .collect())
    }

    fn get_tunnel(&self, mode: TargetMode, id: &str) -> Result<TunnelRef, FreeVpnError> {
        self.tunnels
            .iter()
            .find(|t| t.mode == mode && t.id == id)
            .cloned()
            .ok_or_else(|| FreeVpnError::InvalidInput("not found".to_owned()))
    }

    fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError> {
        Ok(Vec::new())
    }

    fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError> {
        Ok(Vec::new())
    }

    fn create_tunnel(
        &mut self,
        _mode: TargetMode,
        _name: &str,
        _conf: &str,
    ) -> Result<TunnelRef, FreeVpnError> {
        Err(FreeVpnError::InvalidInput("unused".to_owned()))
    }

    fn swap_endpoint(
        &mut self,
        _mode: TargetMode,
        _id: &str,
        _endpoint: &str,
        _opts: &SwapOptions,
    ) -> Result<(), FreeVpnError> {
        Err(FreeVpnError::InvalidInput("unused".to_owned()))
    }

    fn rename_tunnel(
        &mut self,
        _mode: TargetMode,
        _id: &str,
        _new_name: &str,
    ) -> Result<(), FreeVpnError> {
        Err(FreeVpnError::InvalidInput("unused".to_owned()))
    }
}

struct P9WarpRotateApi {
    rotated_warp_plus: bool,
    rotated_account_type: String,
}

impl WarpApiClient for P9WarpRotateApi {
    fn register_new(
        &mut self,
        _pub_key: &str,
        _priv_key: &str,
        _relay_base: &str,
    ) -> Result<WarpAccount, CloudflareApiError> {
        Err(CloudflareApiError::from_response(500, b"unused", false))
    }

    fn rotate_key(
        &mut self,
        existing: &WarpAccount,
        new_pub_key: &str,
        new_priv_key: &str,
    ) -> Result<WarpAccount, CloudflareApiError> {
        Ok(WarpAccount {
            id: existing.id.clone(),
            token: existing.token.clone(),
            private_key: new_priv_key.to_owned(),
            public_key: new_pub_key.to_owned(),
            peer_public_key: existing.peer_public_key.clone(),
            address_v4: existing.address_v4.clone(),
            address_v6: existing.address_v6.clone(),
            client_id: existing.client_id.clone(),
            account_type: self.rotated_account_type.clone(),
            warp_plus: self.rotated_warp_plus,
            license_unverified: false,
            has_token: true,
            imported: false,
            license: String::new(),
            created_at_unix: P9WARP_NOW_UNIX,
            token_origin: existing.token_origin.clone(),
            api_route: existing.api_route.clone(),
        })
    }

    fn put_license(
        &mut self,
        _account: &WarpAccount,
        _license: &str,
    ) -> Result<AccountMeta, CloudflareApiError> {
        Err(CloudflareApiError::from_response(500, b"unused", true))
    }

    fn get_account_meta(&mut self, _account: &WarpAccount) -> Result<AccountMeta, CloudflareApiError> {
        Err(CloudflareApiError::from_response(500, b"unused", false))
    }

    fn delete_registration(&mut self, _account: &WarpAccount) -> Result<(), CloudflareApiError> {
        Ok(())
    }
}

// Case 01: WARP registration response parsing, v0a4005 warp_plus/free-license semantics,
// two-step PATCH merge, key rotation tier preservation, and malformed response rejection.
#[test]
fn p9warp_01_registration_response_and_two_step_patch() {
    let priv_key = p9warp_key_b64(0x11);
    let pub_key = p9warp_must_pub_key(&priv_key);
    let peer = p9warp_key_b64(0x44);
    let peer_split = format!("{}\\r\\n{}", &peer[..12], &peer[12..]);
    let cid = p9warp_bytes_b64(&[1, 2, 3]);
    let cid_split = format!("{}\\n{}", &cid[..2], &cid[2..]);

    // 1. AccountMeta is_warp_plus & definite_tier matrix.
    let meta_cases = [
        ("v0a4005 free quirk warp_plus=true", p9warp_meta("free", true, 0, 0), false, Some(false)),
        ("uppercase trimmed FREE", p9warp_meta("  FREE ", true, 0, 0), false, Some(false)),
        ("empty type with warp_plus=true is ambiguous in PUT", p9warp_meta("", true, 0, 0), true, None),
        ("empty type with warp_plus=false", p9warp_meta("", false, 0, 0), false, None),
        ("quota > 0 promotes empty type", p9warp_meta("", false, 1024, 0), true, Some(true)),
        ("premium_data > 0 promotes free type", p9warp_meta("free", false, 0, 512), true, Some(true)),
        ("unlimited tier", p9warp_meta("unlimited", false, 0, 0), true, Some(true)),
        ("limited tier", p9warp_meta("limited", false, 0, 0), true, Some(true)),
    ];
    for (name, meta, want_plus, want_def) in meta_cases {
        assert_eq!(meta.is_warp_plus(), want_plus, "{name}: is_warp_plus");
        assert_eq!(meta.definite_tier(), want_def, "{name}: definite_tier");
    }

    // 2. Free v0a4005 registration drops auto-free license and canonicalizes fields.
    let raw_free = format!(
        r#"{{
            "id":"reg-free.01",
            "token":"{P9WARP_SYNTH_TOKEN_A}",
            "warp_enabled":true,
            "account":{{"account_type":"free","warp_plus":true,"license":"{P9WARP_SYNTH_LICENSE_B}","quota":null,"premium_data":null}},
            "config":{{
                "client_id":"{cid_split}",
                "peers":[{{"public_key":"{peer_split}"}}],
                "interface":{{"addresses":{{"v4":"172.16.0.8","v6":"2606:4700:0110::0008/128"}}}}
            }}
        }}"#
    );
    let acct = parse_registration_response(raw_free.as_bytes(), &priv_key, &pub_key, P9WARP_NOW_UNIX)
        .expect("free reg response");
    assert_eq!(acct.id, "reg-free.01");
    assert!(acct.has_token);
    assert!(!acct.warp_plus);
    assert!(acct.license.is_empty());
    assert_eq!(acct.peer_public_key, peer);
    assert_eq!(acct.client_id, cid);
    assert_eq!(acct.reserved(), [1, 2, 3]);
    assert_eq!(acct.address_v4, "172.16.0.8");
    assert_eq!(acct.address_v6, "2606:4700:110::8/128");
    assert_eq!(acct.account_type, "free");

    // Public card and Debug output never leak secrets.
    let pub_json = serde_json::to_string(&acct.to_public()).expect("serialize public card");
    let dbg = format!("{acct:?}");
    let secrets = [priv_key.as_str(), P9WARP_SYNTH_TOKEN_A, P9WARP_SYNTH_LICENSE_B];
    p9warp_assert_no_secret("PublicWarpAccount JSON", &pub_json, &secrets);
    p9warp_assert_no_secret("WarpAccount Debug", &dbg, &secrets);

    // 3. Paid registration preserves trimmed license and empty defaults.
    let raw_paid = format!(
        r#"{{
            "id":"reg-plus-02",
            "token":"{P9WARP_SYNTH_TOKEN_B}",
            "warp_enabled":true,
            "account":{{"account_type":"limited","warp_plus":false,"license":"  {P9WARP_SYNTH_LICENSE_A}  "}}
        }}"#
    );
    let paid = parse_registration_response(raw_paid.as_bytes(), &priv_key, &pub_key, P9WARP_NOW_UNIX)
        .expect("paid reg response");
    assert!(paid.warp_plus);
    assert!(paid.license == P9WARP_SYNTH_LICENSE_A, "paid license must be trimmed and preserved");
    assert_eq!(paid.peer_public_key, WARP_PEER_PUBLIC_KEY);
    assert_eq!(paid.address_v4, DEFAULT_TUNNEL_IPV4);
    assert!(paid.address_v6.is_empty());
    assert!(paid.client_id.is_empty());

    // 4. Two-step POST + PATCH: non-empty peers replaces config while keeping POST id/token.
    let post_disabled = format!(
        r#"{{"id":"reg-patch-03","token":"{P9WARP_SYNTH_TOKEN_A}","warp_enabled":false,"config":{{"client_id":"{cid}","peers":[{{"public_key":"{WARP_PEER_PUBLIC_KEY}"}}],"interface":{{"addresses":{{"v4":"172.16.0.2"}}}}}}}}"#
    );
    let patch_with_peers = format!(
        r#"{{"id":"ignored-id","token":"ignored-tok","warp_enabled":true,"config":{{"client_id":"{cid}","peers":[{{"public_key":"{peer}"}}],"interface":{{"addresses":{{"v4":"172.16.0.9"}}}}}}}}"#
    );
    let (patched, needs_enable) = parse_registration_response_with_patch(
        post_disabled.as_bytes(),
        Some(patch_with_peers.as_bytes()),
        &priv_key,
        &pub_key,
        P9WARP_NOW_UNIX,
    )
    .expect("two-step patch");
    assert!(needs_enable);
    assert_eq!(patched.id, "reg-patch-03");
    assert!(patched.token == P9WARP_SYNTH_TOKEN_A, "POST token must be kept");
    assert_eq!(patched.peer_public_key, peer);
    assert_eq!(patched.address_v4, "172.16.0.9");

    // 5. Key rotation preserves warp_plus=true when rotated response has empty account_type.
    let mut data = ModuleData {
        account: Some(p9warp_make_account("rot-1", P9WARP_SYNTH_TOKEN_A, 0x11)),
        ..ModuleData::default()
    };
    let mut rot_api = P9WarpRotateApi {
        rotated_warp_plus: true,
        rotated_account_type: String::new(),
    };
    let dir = P9WarpFakeDir::default();
    let outcome = WarpService::register_account(
        &mut data,
        &mut rot_api,
        &dir,
        &RegisterRequest {
            force: true,
            relay_url: String::new(),
            proxy_url: String::new(),
        },
        [0x22; 32],
    )
    .expect("rotate key");
    assert!(outcome.account.warp_plus, "quota-derived warp_plus must not be overwritten by old free tier");

    // 6. Malformed registration responses rejected.
    let key31 = p9warp_bytes_b64(&[0x22; 31]);
    let cid2 = p9warp_bytes_b64(&[1, 2]);
    let bad_bodies = [
        (
            "bad peer key 31 bytes",
            format!(r#"{{"id":"ok-1","token":"{P9WARP_SYNTH_TOKEN_A}","config":{{"peers":[{{"public_key":"{key31}"}}]}}}}"#),
        ),
        (
            "bad client_id 2 bytes",
            format!(r#"{{"id":"ok-1","token":"{P9WARP_SYNTH_TOKEN_A}","config":{{"client_id":"{cid2}"}}}}"#),
        ),
        (
            "cidr in reg ipv4",
            format!(r#"{{"id":"ok-1","token":"{P9WARP_SYNTH_TOKEN_A}","config":{{"interface":{{"addresses":{{"v4":"172.16.0.2/32"}}}}}}}}"#),
        ),
        (
            "ipv6 in reg ipv4",
            format!(r#"{{"id":"ok-1","token":"{P9WARP_SYNTH_TOKEN_A}","config":{{"interface":{{"addresses":{{"v4":"2606:4700::1"}}}}}}}}"#),
        ),
        (
            "zoned ipv6 in reg",
            format!(r#"{{"id":"ok-1","token":"{P9WARP_SYNTH_TOKEN_A}","config":{{"interface":{{"addresses":{{"v6":"fe80::1%eth0"}}}}}}}}"#),
        ),
    ];
    for (name, body) in bad_bodies {
        let err = parse_registration_response(body.as_bytes(), &priv_key, &pub_key, P9WARP_NOW_UNIX)
            .expect_err("malformed reg response must fail");
        assert!(matches!(err, FreeVpnError::Upstream(_)), "{name}: expected Upstream");
    }
}

// Case 02: Cloudflare API error envelope, fallback retry rules, 404 detection,
// license error mapping, should_carry_license and two-phase apply_license_meta.
#[test]
fn p9warp_02_fallback_errors_and_license_classification() {
    let (code, msg) = parse_cf_api_error(
        br#"{"errors":[{"code":1014,"message":"  Too many connected devices  "},{"code":9999,"message":"ignored"}]}"#,
    );
    assert_eq!(code, 1014);
    assert_eq!(msg, "Too many connected devices");
    assert_eq!(parse_cf_api_error(br#"{"errors":[]}"#), (0, String::new()));
    assert_eq!(parse_cf_api_error(b"not-json"), (0, String::new()));

    for (code, msg, want) in [
        (1014, "", true),
        (0, "Too Many Connected Devices", true),
        (0, "Account reached DEVICE LIMIT", true),
        (0, "Maximum number of devices exceeded", true),
        (0, "Too many requests", false),
        (1046, "Invalid license", false),
    ] {
        assert_eq!(is_license_device_limit_error(code, msg), want, "device limit ({code}, {msg})");
    }
    for (code, msg, want) in [
        (1046, "", true),
        (0, "Invalid License key provided", true),
        (1014, "Too many devices", false),
    ] {
        assert_eq!(is_invalid_license_error(code, msg), want, "invalid license ({code}, {msg})");
    }

    let matrix = [
        ("302 redirect", 302u16, 0i32, "", false, false, false, false, false, LicenseWarning::NotApplied),
        ("400 non-license 1046", 400, 1046, "Invalid license", false, false, false, false, false, LicenseWarning::NotApplied),
        ("400 license 1046", 400, 1046, "Invalid license", true, true, true, false, false, LicenseWarning::InvalidKey),
        ("401 unauthorized", 401, 0, "", false, false, false, false, false, LicenseWarning::NotApplied),
        ("403 waf non-license", 403, 0, "waf", false, false, false, true, false, LicenseWarning::NotApplied),
        ("403 license generic", 403, 0, "blocked", true, true, false, true, false, LicenseWarning::NotApplied),
        ("403 license device limit 1014", 403, 1014, "Too many connected devices", true, true, true, false, false, LicenseWarning::DeviceLimit),
        ("403 license invalid text", 403, 0, "Invalid license", true, true, true, false, false, LicenseWarning::InvalidKey),
        ("404 not found", 404, 0, "", false, false, false, false, true, LicenseWarning::NotApplied),
        ("422 unprocessable", 422, 0, "", false, false, false, false, false, LicenseWarning::NotApplied),
        ("429 rate limited license 1014", 429, 1014, "", true, false, false, true, false, LicenseWarning::NotApplied),
        ("503 upstream license 1046", 503, 1046, "", true, false, false, true, false, LicenseWarning::NotApplied),
    ];
    for (name, status, cf_code, cf_msg, is_lic, want_app, want_perm, want_retry, want_nf, want_warn) in matrix {
        let err = CloudflareApiError {
            status,
            body: cf_msg.to_owned(),
            cf_code,
            cf_message: cf_msg.to_owned(),
            is_license_request: is_lic,
        };
        assert_eq!(err.is_applicable_license_status(), want_app, "{name}: applicable");
        assert_eq!(err.is_permanent_license_error(), want_perm, "{name}: permanent");
        assert_eq!(err.should_retry_fallback(), want_retry, "{name}: should_retry_fallback");
        assert_eq!(err.is_not_found(), want_nf, "{name}: is_not_found");
        assert_eq!(err.license_warning(), want_warn, "{name}: license_warning");
    }

    assert!(!should_carry_license(None));
    let mut base_acct = p9warp_make_account("carry-1", P9WARP_SYNTH_TOKEN_A, 0x11);
    base_acct.warp_plus = true;
    base_acct.license = "   ".to_owned();
    assert!(!should_carry_license(Some(&base_acct)));

    let carry_cases = [
        ("confirmed free non-imported", "FREE", false, false, false, P9WARP_SYNTH_LICENSE_B, false),
        ("imported free with license", "free", false, false, true, P9WARP_SYNTH_LICENSE_A, true),
        ("unverified license", "free", false, true, false, P9WARP_SYNTH_LICENSE_A, true),
        ("empty account_type non-imported", "", false, false, false, P9WARP_SYNTH_LICENSE_A, true),
        ("paid unlimited", "unlimited", true, false, false, P9WARP_SYNTH_LICENSE_A, true),
    ];
    for (name, atype, plus, unv, imp, lic, want) in carry_cases {
        let mut a = p9warp_make_account("carry", P9WARP_SYNTH_TOKEN_A, 0x11);
        a.account_type = atype.to_owned();
        a.warp_plus = plus;
        a.license_unverified = unv;
        a.imported = imp;
        a.license = lic.to_owned();
        assert_eq!(should_carry_license(Some(&a)), want, "{name}");
    }

    // Two-phase apply_license_meta.
    let mut a1 = p9warp_make_account("m1", P9WARP_SYNTH_TOKEN_A, 0x11);
    let get_ok = p9warp_meta("unlimited", true, 0, 0);
    apply_license_meta(
        &mut a1,
        P9WARP_SYNTH_LICENSE_A,
        &p9warp_meta("", true, 0, 0),
        Some(&get_ok),
    );
    assert!(a1.warp_plus);
    assert!(!a1.license_unverified);
    assert_eq!(a1.account_type, "unlimited");
    assert!(a1.license == P9WARP_SYNTH_LICENSE_A, "license preserved on GET ok");

    // Fail closed: без подтверждённого GET ответ PUT (даже с quota=500) не подтверждает тариф.
    let mut a2 = p9warp_make_account("m2", P9WARP_SYNTH_TOKEN_A, 0x11);
    apply_license_meta(
        &mut a2,
        P9WARP_SYNTH_LICENSE_A,
        &p9warp_meta("", false, 500, 0),
        None,
    );
    assert!(!a2.warp_plus);
    assert!(a2.license_unverified);
    assert!(a2.account_type.is_empty());
    assert_eq!(a2.license, P9WARP_SYNTH_LICENSE_A);

    // Fail closed: пустой GET `{}` без тарифных полей тоже оставляет license_unverified=true.
    let mut a2_empty = p9warp_make_account("m2e", P9WARP_SYNTH_TOKEN_A, 0x11);
    let empty_get = p9warp_meta("", false, 0, 0);
    apply_license_meta(
        &mut a2_empty,
        P9WARP_SYNTH_LICENSE_A,
        &p9warp_meta("unlimited", true, 500, 500),
        Some(&empty_get),
    );
    assert!(!a2_empty.warp_plus);
    assert!(a2_empty.license_unverified);
    assert!(a2_empty.account_type.is_empty());

    let mut a3 = p9warp_make_account("m3", P9WARP_SYNTH_TOKEN_A, 0x11);
    a3.account_type = "free".to_owned();
    a3.warp_plus = true;
    apply_license_meta(
        &mut a3,
        P9WARP_SYNTH_LICENSE_A,
        &p9warp_meta("", true, 0, 0),
        None,
    );
    assert!(!a3.warp_plus);
    assert!(a3.license_unverified);
    assert!(a3.account_type.is_empty());
    assert!(a3.license == P9WARP_SYNTH_LICENSE_A, "license preserved on ambiguous PUT");
}

// Case 03: Relay URL normalization, SSRF IP guards, proxy credential redaction, alt API host.
#[test]
fn p9warp_03_relay_policy_ip_guard_and_proxy_redaction() {
    for (ip_str, want_basic, want_relay) in [
        ("0.0.0.0", true, true),
        ("::", true, true),
        ("169.254.169.254", true, true),
        ("fe80::1", true, true),
        ("224.0.0.1", true, true),
        ("ff02::1", true, true),
        ("::ffff:169.254.169.254", true, true),
        ("127.0.0.1", false, true),
        ("::1", false, true),
        ("10.0.0.1", false, true),
        ("172.16.0.2", false, true),
        ("192.168.1.1", false, true),
        ("100.64.0.1", false, true),
        ("100.127.255.254", false, true),
        ("fc00::1", false, true),
        ("fd12::1", false, true),
        ("::ffff:127.0.0.1", false, true),
        ("::ffff:10.0.0.1", false, true),
        ("::ffff:100.64.0.5", false, true),
        ("100.63.255.255", false, false),
        ("100.128.0.0", false, false),
        ("162.159.192.1", false, false),
        ("8.8.8.8", false, false),
        ("2606:4700::1", false, false),
        ("::ffff:162.159.192.1", false, false),
    ] {
        let addr: IpAddr = ip_str.parse().expect("valid ip fixture");
        assert_eq!(is_disallowed_ip(addr), want_basic, "is_disallowed_ip({ip_str})");
        assert_eq!(is_disallowed_relay_ip(addr), want_relay, "is_disallowed_relay_ip({ip_str})");
    }

    for (host, want) in [
        ("[ 127.0.0.1 ]", true),
        ("[::1]", true),
        ("fe80::1%eth0", true),
        ("[::ffff:10.0.0.1]", true),
        ("127.0.0.1%eth0", false),
        ("fe80::1%", false),
        ("162.159.192.1", false),
        ("relay.example.com", false),
        ("", false),
    ] {
        assert_eq!(is_disallowed_relay_literal_ip(host), want, "literal({host})");
    }

    for (input, want) in [
        ("", ""),
        ("   ", ""),
        ("https://relay.example.com/", "https://relay.example.com/v0a4005"),
        ("HTTPS://Relay.Example.COM:8443/api/", "https://Relay.Example.COM:8443/api/v0a4005"),
        ("https://relay.example.com/custom/v0a4005/", "https://relay.example.com/custom/v0a4005"),
        ("https://[2606:4700::1]:8443/", "https://[2606:4700::1]:8443/v0a4005"),
    ] {
        assert_eq!(normalize_relay_base_url(input).expect("valid relay"), want, "relay({input})");
    }

    let bad_relays = [
        "http://relay.example.com".to_owned(),
        format!("https://alice:{P9WARP_SYNTH_PROXY_PWD}@relay.example.com/v0a4005"),
        "https://relay.example.com/v0a4005?k=1".to_owned(),
        "https://relay.example.com/v0a4005#frag".to_owned(),
        "https://localhost/v0a4005".to_owned(),
        "https://sub.localhost/v0a4005".to_owned(),
        "https://127.0.0.1/v0a4005".to_owned(),
        "https://10.0.0.1/v0a4005".to_owned(),
        "https://100.64.0.1/v0a4005".to_owned(),
        "https://169.254.169.254/v0a4005".to_owned(),
        "https://[::1]/v0a4005".to_owned(),
        "https://[::ffff:10.0.0.1]/v0a4005".to_owned(),
        "https://relay.example.com:+443/v0a4005".to_owned(),
        format!("https://alice:{P9WARP_SYNTH_PROXY_PWD}@relay\x7f"),
    ];
    for bad in bad_relays {
        let err = normalize_relay_base_url(&bad).expect_err("bad relay rejected");
        assert!(matches!(err, FreeVpnError::InvalidInput(_)));
        assert_eq!(err.http_status(), 400);
        p9warp_assert_no_secret(
            "normalize_relay_base_url",
            &err.to_string(),
            &[P9WARP_SYNTH_PROXY_PWD, "relay.example.com"],
        );
    }

    let raw_proxy = format!("socks5://alice:{P9WARP_SYNTH_PROXY_PWD}@192.168.1.2:1080/p?k=1");
    assert_eq!(
        redact_url_credentials(&raw_proxy),
        "socks5://alice:xxxxx@192.168.1.2:1080/p?k=1"
    );
    assert_eq!(
        redact_url_credentials(&format!("http://:{P9WARP_SYNTH_PROXY_PWD}@192.168.1.2:8080")),
        "http://:xxxxx@192.168.1.2:8080"
    );

    let raw_err = format!("dial via {raw_proxy}: auth {P9WARP_SYNTH_PROXY_PWD} failed for alice:{P9WARP_SYNTH_PROXY_PWD}");
    let san = sanitize_proxy_error(&raw_err, &raw_proxy);
    assert_eq!(
        san,
        "dial via socks5://***:xxxxx@192.168.1.2:1080/p?k=1: auth xxxxx failed for ***:xxxxx"
    );
    p9warp_assert_no_secret("sanitize_proxy_error", &san, &[P9WARP_SYNTH_PROXY_PWD]);

    // Percent-encoded proxy credentials: neither encoded nor decoded password/user may leak.
    let enc_proxy = format!("socks5://alice:{P9WARP_SYNTH_PROXY_ENC_PWD}@192.168.1.2:1080/p?k=1");
    let enc_err = format!("dial via {enc_proxy}: auth failed for alice:{P9WARP_SYNTH_PROXY_DEC_PWD}");
    let san_enc = sanitize_proxy_error(&enc_err, &enc_proxy);
    assert_eq!(
        san_enc,
        "dial via socks5://***:xxxxx@192.168.1.2:1080/p?k=1: auth failed for ***:xxxxx"
    );
    p9warp_assert_no_secret(
        "sanitize_proxy_error percent-encoded",
        &san_enc,
        &[P9WARP_SYNTH_PROXY_ENC_PWD, P9WARP_SYNTH_PROXY_DEC_PWD],
    );

    let enc_user_proxy = format!("socks5://al%69ce:{P9WARP_SYNTH_PROXY_ENC_PWD}@192.168.1.2:1080");
    let standalone_err = format!(
        "proxy rejected raw={P9WARP_SYNTH_PROXY_ENC_PWD} decoded={P9WARP_SYNTH_PROXY_DEC_PWD} user=al%69ce:bad alice:bad"
    );
    let san_standalone = sanitize_proxy_error(&standalone_err, &enc_user_proxy);
    assert_eq!(
        san_standalone,
        "proxy rejected raw=xxxxx decoded=xxxxx user=***:bad ***:bad"
    );
    p9warp_assert_no_secret(
        "sanitize_proxy_error standalone encoded+decoded",
        &san_standalone,
        &[P9WARP_SYNTH_PROXY_ENC_PWD, P9WARP_SYNTH_PROXY_DEC_PWD, "al%69ce:", "alice:"],
    );

    let bad_pct_proxy = "socks5://alice:p%ZZ99@192.168.1.2:1080";
    let san_bad_pct = sanitize_proxy_error("connect failed with p%ZZ99 for alice:p%ZZ99", bad_pct_proxy);
    p9warp_assert_no_secret("sanitize_proxy_error malformed percent", &san_bad_pct, &["p%ZZ99", "alice:"]);

    assert_eq!(
        alt_api_base_for("https://custom-primary.test", "", API_BASE_ALT).as_deref(),
        Some(API_BASE_ALT)
    );
    assert_eq!(
        alt_api_base_for(API_BASE_PRIMARY, "https://relay.example.com", API_BASE_ALT),
        None
    );
    assert_eq!(alt_api_base_for(API_BASE_ALT, "", API_BASE_ALT), None);
    assert!(should_send_existing_token(""));
    assert!(!should_send_existing_token("https://relay.example.com"));
}

// Case 04: Account and tunnel configuration normalization (filters, AWG, single/multi config,
// iface sanitization, derive_warp_tunnel_name, pick_non_colliding_ipv4).
#[test]
fn p9warp_04_account_and_tunnel_config_normalization() {
    let mut over_ports = vec![0u16, 2408];
    over_ports.extend(1001u16..=1265);
    let f = normalize_filters(Filters {
        protocol: Protocol::Awg,
        adaptive: true,
        search_seconds: 5,
        exclude_colos: [" dme ", "DME", "", "TOOLONG99", "led", "Fi"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        allowed_countries: [" nl ", "DE", "nl"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        ports: over_ports,
        ..Filters::default()
    });
    assert_eq!(f.search_seconds, 12);
    assert_eq!(f.exclude_colos, ["DME", "LED", "FI"]);
    assert_eq!(f.allowed_countries, ["NL", "DE"]);
    assert_eq!(f.ports.len(), 256);
    assert_eq!(f.ports[0], 2408);
    assert_eq!(f.ports[1], 1001);

    assert_eq!(
        normalize_filters(Filters {
            protocol: Protocol::Awg,
            adaptive: true,
            search_seconds: 0,
            ..Filters::default()
        })
        .search_seconds,
        30
    );
    assert_eq!(
        normalize_filters(Filters {
            protocol: Protocol::Awg,
            adaptive: true,
            search_seconds: 999,
            ..Filters::default()
        })
        .search_seconds,
        120
    );
    let f_wg = normalize_filters(Filters {
        protocol: Protocol::Wg,
        adaptive: true,
        search_seconds: 60,
        ..Filters::default()
    });
    assert!(!f_wg.adaptive);
    assert_eq!(f_wg.search_seconds, 0);

    let a1 = normalize_awg_params(AwgParams {
        jc: 200,
        jmin: 50,
        jmax: 20,
        signature_profile: String::new(),
        ..p9warp_zero_awg()
    });
    assert_eq!((a1.jc, a1.jmin, a1.jmax, a1.signature_profile.as_str()), (128, 50, 50, "none"));
    let a2 = normalize_awg_params(AwgParams {
        jc: 4,
        jmin: 100,
        jmax: 2000,
        signature_profile: "dns".to_owned(),
        ..p9warp_zero_awg()
    });
    assert_eq!((a2.jmax, a2.signature_profile.as_str()), (1280, "dns"));

    let cfg_single = normalize_config(FreeVpnConfig {
        profile_mode: ProfileMode::Single,
        scan_interface: "eth3;evil".to_owned(),
        profiles: vec![
            Profile {
                id: "p1".to_owned(),
                name: String::new(),
                enabled: false,
                target_mode: TargetMode::Kernel,
                target_id: "t1".to_owned(),
                filters: Filters::default(),
                provider: ProviderKind::Warp,
            },
            Profile {
                id: "p2".to_owned(),
                name: String::new(),
                enabled: true,
                target_mode: TargetMode::Kernel,
                target_id: "t2".to_owned(),
                filters: Filters::default(),
                provider: ProviderKind::Warp,
            },
            Profile {
                id: "p3".to_owned(),
                name: String::new(),
                enabled: true,
                target_mode: TargetMode::Native,
                target_id: "t3".to_owned(),
                filters: Filters {
                    exclude_colos: vec!["DME".to_owned()],
                    allowed_countries: vec!["NL".to_owned()],
                    ..Filters::default()
                },
                provider: ProviderKind::Proton,
            },
        ],
        ..FreeVpnConfig::default()
    });
    assert!(cfg_single.scan_interface.is_empty());
    assert_eq!(cfg_single.active_profile_id, "p2");
    assert!(!cfg_single.profiles[0].enabled);
    assert!(cfg_single.profiles[1].enabled);
    assert!(!cfg_single.profiles[2].enabled);
    assert!(cfg_single.profiles[2].filters.exclude_colos.is_empty());
    assert_eq!(cfg_single.profiles[2].filters.allowed_countries, ["NL"]);

    let cfg_missing = normalize_config(FreeVpnConfig {
        profile_mode: ProfileMode::Single,
        active_profile_id: "does-not-exist".to_owned(),
        scan_interface: "nwg_1.0-a".to_owned(),
        profiles: vec![Profile {
            id: "p1".to_owned(),
            name: String::new(),
            enabled: true,
            target_mode: TargetMode::Kernel,
            target_id: "t1".to_owned(),
            filters: Filters::default(),
            provider: ProviderKind::Warp,
        }],
        ..FreeVpnConfig::default()
    });
    assert!(cfg_missing.active_profile_id.is_empty());
    assert!(!cfg_missing.profiles[0].enabled);
    assert_eq!(cfg_missing.scan_interface, "nwg_1.0-a");
    assert!(sanitize_iface_name(&"a".repeat(33)).is_empty());
    assert_eq!(sanitize_iface_name("ppp0"), "ppp0");

    let over64 = format!("WARP {}", "9".repeat(60));
    for (cur, colo, want) in [
        ("WARP", "hel", Some("WARP HEL")),
        ("WARP HEL", "fra", Some("WARP FRA")),
        ("WARP HEL", "hel", None),
        ("WARP 2", "ams", Some("WARP AMS 2")),
        ("WARP-in-WARP HEL 3", "tll", Some("WARP-in-WARP TLL 3")),
        ("WARP Mom", "hel", None),
        ("WARP AWG", "hel", None),
        ("WARP", "DNS", None),
        ("WARP", "HE", None),
        (over64.as_str(), "HEL", None),
    ] {
        assert_eq!(derive_warp_tunnel_name(cur, colo).as_deref(), want, "derive({cur},{colo})");
    }

    let used = ["172.16.0.2/32".to_owned(), "172.16.0.3".to_owned()];
    assert_eq!(
        pick_non_colliding_ipv4("172.16.0.2", &used, &["172.16.0.4/32"]),
        "172.16.0.5"
    );
    assert_eq!(
        pick_non_colliding_ipv4("172.16.0.9", &used, &["172.16.0.4"]),
        "172.16.0.9"
    );
}

// Case 05: Endpoint validation, CPS decoding, fit_signature and validate_override_awg.
#[test]
fn p9warp_05_endpoint_validation_cps_and_override_awg() {
    for ok_ep in [
        "162.159.192.1:2408",
        "[2606:4700:d0::a29f:c001]:2408",
        "[162.159.192.1]:4500",
        "162.159.192.1:02408",
        "162.159.192.1:65535",
    ] {
        assert!(valid_endpoint(ok_ep).is_ok(), "valid_endpoint({ok_ep})");
    }
    for bad_ep in [
        "",
        "162.159.192.1",
        "162.159.192.1:0",
        "162.159.192.1:65536",
        "162.159.192.1:+2408",
        "162.159.192.1:-1",
        " 162.159.192.1:2408",
        "162.159.192.1:2408\n",
        "engage.cloudflareclient.com:2408",
        "[fe80::1%eth0]:2408",
        "::1:2408",
    ] {
        let err = valid_endpoint(bad_ep).expect_err("bad endpoint rejected");
        assert!(matches!(err, FreeVpnError::InvalidInput(_)), "bad({bad_ep})");
        assert_eq!(err.http_status(), 400);
    }

    assert_eq!(endpoint_host("162.159.192.1:2408"), "162.159.192.1");
    assert_eq!(endpoint_host("162.159.192.1"), "162.159.192.1");
    assert_eq!(endpoint_ipv4("162.159.192.1:2408").as_deref(), Some("162.159.192.1"));
    assert_eq!(endpoint_ipv4("engage.cloudflareclient.com:2408"), None);
    assert_eq!(endpoint_ipv4("[2606:4700::1]:2408"), None);
    assert_eq!(bare_ip_host("172.16.0.2/32").as_deref(), Some("172.16.0.2"));
    assert_eq!(bare_ip_host("2606:4700::1/128"), None);

    let raw = cps_to_raw("<b 0xdeadbeef><c><b 0X0102>", 0, |_| {}).expect("cps");
    assert_eq!(p9warp_hex(&raw), "deadbeef000000000102");
    let nested_tag = cps_to_raw("<a<b 0xdead>>", 0, |_| {}).expect("nested bracket cps");
    assert_eq!(p9warp_hex(&nested_tag), "dead");

    let over_1500 = format!("<b 0x{}>", "aa".repeat(1501));
    for bad_cps in ["<r 2049>", "<r -1>", "<r +5>", "<r abc>", "<b 0x123>", "<zz 1>", over_1500.as_str()] {
        assert!(cps_to_raw(bad_cps, 0, |_| {}).is_err(), "cps({bad_cps})");
    }

    // Total I1..I5 char ceiling (3500 chars, signature.MaxSignatureChars) prevents awg setconf overflow.
    let pkt_1000 = format!("<b 0x{}>", "aa".repeat(1000)); // 2006 chars, 1000 raw bytes
    let over_chars_err = validate_override_awg(
        AwgParams {
            signature_profile: "custom".to_owned(),
            i1: pkt_1000.clone(),
            i2: pkt_1000,
            ..p9warp_zero_awg()
        },
        1,
    )
    .expect_err("total signature chars > 3500 must fail");
    assert!(matches!(over_chars_err, FreeVpnError::InvalidInput(_)));

    // ensure_signature with custom preset and empty domain falls back to default pool.
    let mut custom_empty = AwgParams {
        signature_profile: "quic_initial".to_owned(),
        signature_host_preset: "custom".to_owned(),
        ..p9warp_zero_awg()
    };
    assert!(ensure_signature(&mut custom_empty, 3).expect("ensure_signature fallback"));
    assert!(!custom_empty.i1.is_empty());
    assert!(!custom_empty.generated_domain.is_empty());

    // save_config trims " none " and " custom " signature_profile consistently.
    let mut cfg_data = ModuleData::default();
    let saved_none = WarpService::save_config(
        &mut cfg_data,
        None,
        FreeVpnConfig {
            awg: AwgParams {
                signature_profile: " none ".to_owned(),
                ..p9warp_zero_awg()
            },
            ..FreeVpnConfig::default()
        },
        1,
    )
    .expect("save_config trimmed none");
    assert_eq!(saved_none.awg.signature_profile, "none");
    let saved_custom = WarpService::save_config(
        &mut cfg_data,
        None,
        FreeVpnConfig {
            awg: AwgParams {
                signature_profile: " custom ".to_owned(),
                i1: "<b 0x1122>".to_owned(),
                ..p9warp_zero_awg()
            },
            ..FreeVpnConfig::default()
        },
        2,
    )
    .expect("save_config trimmed custom");
    assert_eq!(saved_custom.awg.signature_profile, "custom");

    let long_i1 = format!("<b 0x{}>", "ab".repeat(1300));
    let want_fit = format!("<b 0x{}>", "ab".repeat(P9WARP_NESTED_SIG_MAX));
    let fitted = fit_signature(
        AwgParams {
            signature_profile: "custom".to_owned(),
            i1: long_i1,
            i2: "<b 0xdead><c>".to_owned(),
            ..p9warp_zero_awg()
        },
        P9WARP_NESTED_SIG_MAX,
        0,
        |_| {},
    )
    .expect("fit_signature");
    assert_eq!(fitted.i1, want_fit);
    assert_eq!(fitted.i2, "<b 0xdead><c>");
    assert!(
        fit_signature(
            AwgParams {
                i3: "<zz 1>".to_owned(),
                ..p9warp_zero_awg()
            },
            P9WARP_NESTED_SIG_MAX,
            0,
            |_| {},
        )
        .is_err()
    );

    let ov_none = validate_override_awg(
        AwgParams {
            signature_profile: "none".to_owned(),
            jc: 200,
            jmin: 50,
            jmax: 10,
            i1: "<b 0x11>".to_owned(),
            generated_domain: "a.com".to_owned(),
            content_padding: " 10 - 20 ".to_owned(),
            ..p9warp_zero_awg()
        },
        1,
    )
    .expect("override none");
    assert_eq!(ov_none.signature_profile, "none");
    assert_eq!((ov_none.jc, ov_none.jmin, ov_none.jmax), (128, 50, 50));
    assert!(ov_none.i1.is_empty());
    assert!(ov_none.generated_domain.is_empty());
    assert_eq!(ov_none.content_padding, "10-20");

    let ov_named = validate_override_awg(
        AwgParams {
            signature_profile: "dns".to_owned(),
            i1: "<b 0xdead>".to_owned(),
            signature_host_preset: "ru".to_owned(),
            ..p9warp_zero_awg()
        },
        1,
    )
    .expect("override dns");
    assert_eq!(ov_named.i1, "<b 0xdead>");
    assert_eq!(ov_named.signature_host_preset, "ru_whitelist");

    for bad_ov in [
        AwgParams {
            signature_profile: "dns".to_owned(),
            i1: "<zz 1>".to_owned(),
            ..p9warp_zero_awg()
        },
        AwgParams {
            signature_profile: "custom".to_owned(),
            i1: "<b 0x01>\nPostUp = x".to_owned(),
            ..p9warp_zero_awg()
        },
        AwgParams {
            signature_profile: "custom".to_owned(),
            content_padding: "100-10".to_owned(),
            ..p9warp_zero_awg()
        },
    ] {
        let err = validate_override_awg(bad_ov, 1).expect_err("bad override rejected");
        assert!(matches!(err, FreeVpnError::InvalidInput(_)));
    }
}

// Case 06: Candidate ordering (sort_hits), scanner defaults, LimitedStderr and build_scan_params parity.
#[test]
fn p9warp_06_candidate_ordering_and_scan_defaults() {
    assert_eq!(DEFAULT_PREFIXES.len(), 15);
    assert_eq!(DEFAULT_PORTS.len(), 54);
    assert_eq!(SCANNER_BIN_REL, "bin/awgm-warpscout");

    let make_hit = |ep: &str, hs: u32, ping: u32| Hit {
        awg: None,
        endpoint: ep.to_owned(),
        handshake_ms: hs,
        ping_ms: ping,
        colo: String::new(),
        loc: String::new(),
        warp: String::new(),
        tg_ok: false,
    };
    let mut hits = [
        make_hit("ep-zero-b", 12, 0),
        make_hit("ep-40", 10, 40),
        make_hit("ep-25-slow", 30, 25),
        make_hit("ep-25-tie-1", 10, 25),
        make_hit("ep-25-tie-2", 10, 25),
        make_hit("ep-zero-a", 5, 0),
    ];
    sort_hits(&mut hits);
    let got_order: Vec<&str> = hits.iter().map(|h| h.endpoint.as_str()).collect();
    assert_eq!(
        got_order,
        ["ep-25-tie-1", "ep-25-tie-2", "ep-25-slow", "ep-40", "ep-zero-a", "ep-zero-b"]
    );

    let ev = EngineEvent {
        kind: "hit".to_owned(),
        endpoint: P9WARP_ENDPOINT_A.to_owned(),
        handshake_ms: 14,
        ping_ms: 22,
        colo: "HEL".to_owned(),
        loc: "FI".to_owned(),
        warp: "plus".to_owned(),
        tg_ok: true,
        ..EngineEvent::default()
    };
    let h = ev.to_hit(None);
    assert_eq!(h.endpoint, P9WARP_ENDPOINT_A);
    assert_eq!((h.handshake_ms, h.ping_ms), (14, 22));
    assert_eq!((h.colo.as_str(), h.loc.as_str(), h.warp.as_str(), h.tg_ok), ("HEL", "FI", "plus", true));

    let mut lb = LimitedStderr::default();
    lb.push(&[b'a'; 1500]);
    lb.push(&[b'b'; 1000]);
    assert_eq!(lb.len(), MAX_ENGINE_STDERR_BYTES);
    let s = lb.as_str_lossy();
    assert_eq!(s.as_bytes()[1499], b'a');
    assert_eq!(s.as_bytes()[1500], b'b');

    assert_eq!(resolve_scan_iface("ppp0", "eth3", "eth2"), "ppp0");
    assert_eq!(resolve_scan_iface("bad;cmd", "eth3", "eth2"), "eth3");
    assert_eq!(resolve_scan_iface("", "eth3", "eth2"), "eth3");

    let acct = p9warp_make_account("acc-scan-1", P9WARP_SYNTH_TOKEN_A, 0x22);
    let awg = AwgParams {
        signature_profile: "custom".to_owned(),
        jc: 4,
        jmin: 40,
        jmax: 70,
        i1: "<b 0xdeadbeef><c>".to_owned(),
        ..p9warp_zero_awg()
    };
    let params = build_scan_params(
        &ScanRequest {
            filters: Filters {
                protocol: Protocol::Awg,
                exclude_colos: vec![" dme ".to_owned(), "led".to_owned()],
                allowed_countries: vec!["fi".to_owned()],
                max_rtt_ms: 80,
                require_telegram: true,
                ports: vec![0, 2408, 4500],
                ..Filters::default()
            },
            max_hits: 15,
            max_candidates: 25_000,
            endpoints: vec![P9WARP_ENDPOINT_A.to_owned()],
            ..ScanRequest::default()
        },
        &acct,
        &awg,
        "eth3",
        "eth2",
        &[P9WARP_ENDPOINT_B.to_owned()],
        1,
    )
    .expect("build_scan_params AWG");
    assert_eq!(params.tunnel_ip, DEFAULT_TUNNEL_IPV4);
    assert_eq!(params.reserved, [0, 0, 0]);
    assert_eq!(params.ifname, "eth3");
    assert_eq!(
        (params.max_candidates, params.max_hits, params.concurrency, params.pps, params.timeout_ms, params.deadline_ms),
        (20_000, 15, 48, 200, 1500, 180_000)
    );
    assert_eq!((params.durability_pings, params.durability_interval_ms), (8, 180));
    let params_json = serde_json::to_string(&params).expect("serialize ScanParams");
    assert!(params_json.contains("\"durability_pings\":8"));
    assert!(params_json.contains("\"durability_interval_ms\":180"));
    let mut zero_dur = params.clone();
    zero_dur.durability_pings = 0;
    zero_dur.durability_interval_ms = 0;
    let zero_dur_json = serde_json::to_string(&zero_dur).expect("serialize ScanParams zero durability");
    assert!(!zero_dur_json.contains("durability_pings"));
    assert!(!zero_dur_json.contains("durability_interval_ms"));

    // EngineEvent JSON parity: missing "type" defaults to "", zero/empty optional fields omitted.
    let ev_empty = parse_engine_event_line("{}").expect("parse empty object").expect("Some empty event");
    assert!(ev_empty.kind.is_empty());
    let ev_partial = parse_engine_event_line(r#"{"total":5}"#).expect("parse partial").expect("Some partial");
    assert!(ev_partial.kind.is_empty());
    assert_eq!(ev_partial.total, 5);
    let ev_start_json = serde_json::to_string(&EngineEvent {
        kind: "start".to_owned(),
        total: 10,
        ..EngineEvent::default()
    })
    .expect("serialize start event");
    assert!(ev_start_json.contains("\"type\":\"start\""));
    assert!(ev_start_json.contains("\"total\":10"));
    assert!(!ev_start_json.contains("ping_ms"));
    assert!(!ev_start_json.contains("endpoint"));
    assert!(!ev_start_json.contains("tg_ok"));
    assert!(params.probe_tg && params.require_tg && params.probe_trace && params.require_trace);
    assert_eq!((params.awg.jc, params.awg.jmin, params.awg.jmax), (4, 40, 70));
    assert_eq!(params.awg.i[0], "deadbeef00000000");
    assert_eq!(params.ports, [2408, 4500]);

    // Named base profile with empty I1 auto-populates signature hex (parity with Go awgForUse).
    let auto_sig_params = build_scan_params(
        &ScanRequest {
            filters: Filters {
                protocol: Protocol::Awg,
                ..Filters::default()
            },
            ..ScanRequest::default()
        },
        &acct,
        &AwgParams::default(),
        "eth3",
        "eth2",
        &[],
        7,
    )
    .expect("build_scan_params auto signature");
    assert!(!auto_sig_params.awg.i[0].is_empty());

    let wg_params = build_scan_params(
        &ScanRequest {
            filters: Filters {
                protocol: Protocol::Wg,
                ..Filters::default()
            },
            max_hits: 20,
            ifname: "ppp0".to_owned(),
            ..ScanRequest::default()
        },
        &acct,
        &awg,
        "eth3",
        "eth2",
        &[],
        1,
    )
    .expect("build_scan_params WG");
    assert_eq!(wg_params.awg, EngineAwg::default());
    assert_eq!(wg_params.ifname, "ppp0");
    assert_eq!(wg_params.max_candidates, 1500);
    assert_eq!(wg_params.ports.len(), 54);
}

// Case 07: Key ownership detection, interruption rules, and route-aware scan account selection.
#[test]
fn p9warp_07_key_ownership_and_scan_account_selection() {
    let acct = p9warp_make_account("acc-own-1", P9WARP_SYNTH_TOKEN_A, 0x33);
    let pub_key = acct.public_key.clone();
    let other_pub = p9warp_must_pub_key(&p9warp_key_b64(0x44));

    let keys = [
        TunnelKeyRef {
            mode: TargetMode::Kernel,
            id: "t1".to_owned(),
            name: "  WARP Live  ".to_owned(),
            local_public_key: pub_key.clone(),
            protected: false,
        },
        TunnelKeyRef {
            mode: TargetMode::Native,
            id: "t2".to_owned(),
            name: "   ".to_owned(),
            local_public_key: String::new(),
            protected: false,
        },
        TunnelKeyRef {
            mode: TargetMode::Kernel,
            id: "t3".to_owned(),
            name: "Foreign".to_owned(),
            local_public_key: other_pub.clone(),
            protected: true,
        },
    ];
    let tunnel_accts = [
        TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t1".to_owned(),
            account: acct.clone(),
        },
        TunnelAccount {
            tunnel_mode: TargetMode::Native,
            tunnel_id: "t2".to_owned(),
            account: acct.clone(),
        },
        TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-dead".to_owned(),
            account: acct.clone(),
        },
    ];

    let owners = key_owners_in_list(&keys, &tunnel_accts, &format!(" {pub_key} "));
    assert_eq!(owners.len(), 2);
    assert_eq!((owners[0].id.as_str(), owners[0].name.as_str()), ("t1", "WARP Live"));
    assert_eq!((owners[1].id.as_str(), owners[1].name.as_str()), ("t2", "t2"));
    assert!(key_owners_in_list(&keys, &tunnel_accts, "   ").is_empty());

    assert!(may_interrupt_owners(&[]));
    assert!(may_interrupt_owners(&[TunnelKeyRef {
        mode: TargetMode::Kernel,
        id: "t1".to_owned(),
        name: "t1".to_owned(),
        local_public_key: pub_key.clone(),
        protected: false,
    }]));
    assert!(!may_interrupt_owners(&[TunnelKeyRef {
        mode: TargetMode::Kernel,
        id: "t1".to_owned(),
        name: "t1".to_owned(),
        local_public_key: pub_key.clone(),
        protected: true,
    }]));
    assert!(!may_interrupt_owners(&owners));

    // Route-aware selection blocks stopped outer WARP, unknown outer key, own outer key, and list errors.
    let dir_empty = P9WarpFakeDir::default();
    let outer_stopped = TunnelRef {
        mode: TargetMode::Native,
        id: "outer".to_owned(),
        name: "Outer".to_owned(),
        iface: "nwg0".to_owned(),
        endpoint: P9WARP_ENDPOINT_A.to_owned(),
        address_v4: DEFAULT_TUNNEL_IPV4.to_owned(),
        local_public_key: other_pub,
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: false,
        protected: false,
        protect_reason: String::new(),
    };
    assert_eq!(
        select_scan_account_for_route(Some(&acct), &[], &dir_empty, Some(&outer_stopped))
            .expect_err("stopped outer warp")
            .code(),
        "freevpn.conflict"
    );

    let mut outer_same_key = outer_stopped.clone();
    outer_same_key.running = true;
    outer_same_key.local_public_key = pub_key;
    assert_eq!(
        select_scan_account_for_route(Some(&acct), &[], &dir_empty, Some(&outer_same_key))
            .expect_err("own key through warp")
            .code(),
        "freevpn.key_in_use"
    );

    let dir_err = P9WarpFakeDir {
        list_error: Some("core down".to_owned()),
        ..P9WarpFakeDir::default()
    };
    assert_eq!(
        select_scan_account_for_route(Some(&acct), &[], &dir_err, None)
            .expect_err("fail-closed on list_keys error")
            .http_status(),
        502
    );
}

// Case 08: Adaptive mask budget, candidate order, AWG3 flag preservation and deterministic search.
#[test]
fn p9warp_08_adaptive_budget_and_selection() {
    assert_eq!(
        ADAPTIVE_CANDIDATES,
        [
            ("quic_initial", "ru_whitelist"),
            ("quic_initial", "default"),
            ("dns", ""),
            ("stun", ""),
            ("dtls", ""),
            ("sip", ""),
        ]
    );

    let budget_cases = [
        ("adaptive off", Filters { protocol: Protocol::Awg, adaptive: false, search_seconds: 60, ..Filters::default() }, false, 0u32),
        ("wg protocol", Filters { protocol: Protocol::Wg, adaptive: true, search_seconds: 60, ..Filters::default() }, false, 0),
        ("nested warp", Filters { protocol: Protocol::Awg, adaptive: true, search_seconds: 60, ..Filters::default() }, true, 0),
        ("default 30s", Filters { protocol: Protocol::Awg, adaptive: true, search_seconds: 0, ..Filters::default() }, false, 30_000),
        ("clamp min 12s", Filters { protocol: Protocol::Awg, adaptive: true, search_seconds: 5, ..Filters::default() }, false, 12_000),
        ("clamp max 120s", Filters { protocol: Protocol::Awg, adaptive: true, search_seconds: 500, ..Filters::default() }, false, 120_000),
    ];
    for (name, f, nested, want_ms) in budget_cases {
        assert_eq!(adaptive_budget_ms(&f, nested), want_ms, "{name}");
    }

    let base = AwgParams {
        timing_jitter: true,
        content_padding: "10-100".to_owned(),
        random_trailers: true,
        disable_cookies: true,
        i1: "<b 0x11>".to_owned(),
        ..p9warp_zero_awg()
    };
    let cand = preserve_awg3_flags(
        AwgParams {
            signature_profile: "dns".to_owned(),
            i1: "<b 0x22>".to_owned(),
            ..p9warp_zero_awg()
        },
        &base,
    );
    assert!(cand.timing_jitter && cand.random_trailers && cand.disable_cookies);
    assert_eq!(cand.content_padding, "10-100");
    assert_eq!(cand.i1, "<b 0x22>");

    let f_on = Filters {
        protocol: Protocol::Awg,
        adaptive: true,
        search_seconds: 30,
        ..Filters::default()
    };
    let hit_sample = Hit {
        awg: None,
        endpoint: P9WARP_ENDPOINT_A.to_owned(),
        handshake_ms: 10,
        ping_ms: 20,
        colo: "HEL".to_owned(),
        loc: "FI".to_owned(),
        warp: "on".to_owned(),
        tg_ok: false,
    };

    // Current mask succeeds -> 1 trial, hit.awg == None.
    let res_ok = run_adaptive_search(&f_on, &base, 120_000, 1500, false, 1, |_| {
        Ok((vec![hit_sample.clone()], 500, false))
    })
    .expect("adaptive pass 0 ok");
    assert_eq!(res_ok.trials_run, 1);
    assert_eq!(res_ok.hits.len(), 1);
    assert!(res_ok.hits[0].awg.is_none());

    // Engine error on current mask stops immediately without alternatives.
    let mut calls = 0usize;
    let err = run_adaptive_search(&f_on, &base, 120_000, 1500, false, 1, |_| {
        calls += 1;
        Err(FreeVpnError::Upstream("engine boom".to_owned()))
    })
    .expect_err("engine error stops search");
    assert_eq!(calls, 1);
    assert_eq!(err.http_status(), 502);

    // Current mask blocked -> candidate 1 (quic_initial + ru_whitelist) wins with AWG3 flags preserved.
    let mut step = 0usize;
    let mut seen_deadlines = Vec::new();
    let res_alt = run_adaptive_search(&f_on, &base, 120_000, 1500, false, 1, |trial| {
        step += 1;
        seen_deadlines.push((trial.deadline_ms, trial.max_candidates));
        if step == 2 {
            Ok((vec![hit_sample.clone()], 1000, false))
        } else {
            Ok((Vec::new(), 1000, false))
        }
    })
    .expect("adaptive alt win");
    assert_eq!(res_alt.trials_run, 2);
    assert_eq!(seen_deadlines[1], (5000, 100)); // 30000 / 6 = 5000ms, 5000 * 20 / 1000 = 100 candidates
    let won = res_alt.hits[0].awg.as_ref().expect("winning mask attached");
    assert_eq!(won.signature_profile, "quic_initial");
    assert_eq!(won.signature_host_preset, "ru_whitelist");
    assert!(won.timing_jitter && won.random_trailers && won.disable_cookies);
    assert_eq!(won.content_padding, "10-100");
}

// Case 09: find-junk request normalization, deadline calculation, attempt usability/ranking,
// working>total clamping and AWG3 merge.
#[test]
fn p9warp_09_find_junk_normalization_ranking_and_merge() {
    let n1 = normalize_find_junk_request(FindJunkRequest {
        i1_profile: " QUIC ".to_owned(),
        host_preset: "default".to_owned(),
        domains: "https://Example.ORG/path, ya.ru, example.org".to_owned(),
        max_attempts: 50,
        threshold_pct: 10,
        per_subnet: 9,
        ..FindJunkRequest::default()
    })
    .expect("n1");
    assert_eq!(n1.i1_profile, "quic_initial");
    assert_eq!(n1.host_preset, "custom");
    assert_eq!(n1.domains, "example.org, ya.ru");
    assert_eq!((n1.max_attempts, n1.threshold_pct, n1.per_subnet), (30, 50, 5));

    // Custom preset with empty domains deferred to resolve_find_junk_domains (Go parity).
    let n2 = normalize_find_junk_request(FindJunkRequest {
        i1_profile: String::new(),
        host_preset: "custom".to_owned(),
        ..FindJunkRequest::default()
    })
    .expect("n2 custom preset deferred");
    assert_eq!((n2.i1_profile.as_str(), n2.host_preset.as_str()), ("random", "custom"));
    assert_eq!((n2.max_attempts, n2.threshold_pct, n2.per_subnet), (10, 95, 2));
    let (resolved_preset, resolved_domains) = resolve_find_junk_domains(
        &n2,
        &AwgParams {
            signature_domain: "example.org".to_owned(),
            ..p9warp_zero_awg()
        },
    )
    .expect("config fallback domain resolves");
    assert_eq!(resolved_preset, "custom");
    assert_eq!(resolved_domains, ["example.org"]);
    assert!(resolve_find_junk_domains(&n2, &p9warp_zero_awg()).is_err());

    let n3 = normalize_find_junk_request(FindJunkRequest {
        i1_profile: "DNS".to_owned(),
        host_preset: "ru".to_owned(),
        threshold_pct: 120,
        ..FindJunkRequest::default()
    })
    .expect("n3");
    assert_eq!((n3.i1_profile.as_str(), n3.host_preset.as_str(), n3.threshold_pct), ("dns", "ru_whitelist", 100));

    for bad in [
        FindJunkRequest {
            i1_profile: "bogus".to_owned(),
            ..FindJunkRequest::default()
        },
        FindJunkRequest {
            host_preset: "bogus".to_owned(),
            ..FindJunkRequest::default()
        },
        FindJunkRequest {
            domains: "singlelabel".to_owned(),
            ..FindJunkRequest::default()
        },
    ] {
        let err = normalize_find_junk_request(bad).expect_err("bad find-junk req");
        assert!(matches!(err, FreeVpnError::InvalidInput(_)));
    }

    for (samples, outer, want) in [
        (0usize, false, 20_000u32),
        (0, true, 20_000),
        (15, true, 72_500),
        (1, false, 25_000),
        (24, false, 25_000),
        (25, false, 25_000),
        (48, false, 25_000),
        (49, false, 28_000),
        (72, false, 28_000),
        (73, false, 34_000),
    ] {
        assert_eq!(find_junk_deadline_ms(samples, outer), want, "deadline({samples},{outer})");
    }

    let mk = |working: u32, total: u32, pct: u32, ping: u32, incomplete: bool| JunkAttempt {
        attempt: 1,
        awg: p9warp_zero_awg(),
        profile: "dns".to_owned(),
        domain: String::new(),
        working,
        scanned: total,
        total,
        pct,
        avg_ping_ms: ping,
        duration_ms: 100,
        incomplete,
        good_enough: false,
    };
    assert!(!is_usable_junk_attempt(&mk(10, 10, 100, 20, true)));
    assert!(!is_usable_junk_attempt(&mk(1, 0, 0, 20, false)));
    assert!(!is_usable_junk_attempt(&mk(0, 10, 0, 20, false)));
    assert!(is_usable_junk_attempt(&mk(1, 10, 10, 20, false)));

    let base = mk(8, 10, 80, 40, false);
    assert!(better_junk_attempt(&mk(1, 10, 10, 0, false), None));
    assert!(better_junk_attempt(&mk(9, 15, 60, 100, false), Some(&base)));
    assert!(better_junk_attempt(&mk(8, 9, 90, 100, false), Some(&base)));
    assert!(better_junk_attempt(&mk(8, 10, 80, 25, false), Some(&base)));
    assert!(!better_junk_attempt(&mk(8, 10, 80, 0, false), Some(&base)));
    assert!(better_junk_attempt(&mk(8, 10, 80, 50, false), Some(&mk(8, 10, 80, 0, false))));

    // Coordinator clamps working > total before storing and ranking (Go parity).
    let mut fj = FindJunkCoordinator::new();
    let (run_id, _) = fj
        .start(FindJunkRequest::default(), true, false, true, "eth3".to_owned(), P9WARP_NOW_UNIX)
        .expect("start find-junk");
    let stop = fj.record_attempt(run_id, mk(20, 15, 0, 30, false));
    assert!(stop);
    assert_eq!(fj.status().attempts[0].working, 15);
    assert_eq!(fj.status().attempts[0].pct, 100);
    assert_eq!(fj.status().best.as_ref().expect("best").working, 15);

    let cur = AwgParams {
        signature_host_preset: "ru_whitelist".to_owned(),
        signature_domain: "ya.ru".to_owned(),
        timing_jitter: true,
        content_padding: "10-100".to_owned(),
        random_trailers: true,
        disable_cookies: true,
        ..p9warp_zero_awg()
    };
    let merged_none = merge_preserved_awg3(
        AwgParams {
            signature_profile: "none".to_owned(),
            jc: 5,
            ..p9warp_zero_awg()
        },
        &cur,
    );
    assert_eq!(merged_none.signature_host_preset, "ru_whitelist");
    assert_eq!(merged_none.signature_domain, "ya.ru");
    assert!(merged_none.timing_jitter && merged_none.random_trailers && merged_none.disable_cookies);
    assert_eq!(merged_none.content_padding, "10-100");

    let merged_dom = merge_preserved_awg3(
        AwgParams {
            signature_profile: "quic_initial".to_owned(),
            generated_domain: "vk.com".to_owned(),
            ..p9warp_zero_awg()
        },
        &cur,
    );
    assert!(merged_dom.signature_host_preset.is_empty());
    assert!(merged_dom.signature_domain.is_empty());
    assert_eq!(merged_dom.generated_domain, "vk.com");
}

// Case 10: ExportConf validation/filename/MTU/protocol, target ordering/error, and prepare_swap guards.
#[test]
fn p9warp_10_export_conf_and_target_ordering() {
    let acct = p9warp_make_account("acc-exp-1", P9WARP_SYNTH_TOKEN_A, 0x55);
    let data = ModuleData {
        account: Some(acct),
        config: FreeVpnConfig {
            awg: AwgParams {
                signature_profile: "custom".to_owned(),
                jc: 4,
                jmin: 40,
                jmax: 70,
                i1: "<b 0x1122>".to_owned(),
                timing_jitter: true,
                content_padding: "10-100".to_owned(),
                random_trailers: true,
                disable_cookies: true,
                ..p9warp_zero_awg()
            },
            ..FreeVpnConfig::default()
        },
        owned: vec!["k1".to_owned(), "n1".to_owned()],
        ..ModuleData::default()
    };

    let exp_awg = WarpService::export_conf(
        &data,
        &ExportRequest {
            endpoint: P9WARP_ENDPOINT_A.to_owned(),
            colo: " hel ".to_owned(),
            protocol: String::new(),
            mtu: 0,
            awg: None,
        },
        1,
    )
    .expect("export AWG");
    assert_eq!(exp_awg.filename, "warp-hel-awg.conf");
    assert!(exp_awg.content.contains("MTU = 1280\n"));
    assert!(exp_awg.content.contains("I1 = <b 0x1122>\n"));

    let exp_wg = WarpService::export_conf(
        &data,
        &ExportRequest {
            endpoint: P9WARP_ENDPOINT_A.to_owned(),
            colo: "INVALID!".to_owned(),
            protocol: "WG".to_owned(),
            mtu: 1220,
            awg: None,
        },
        1,
    )
    .expect("export WG");
    assert_eq!(exp_wg.filename, "warp-wg.conf");
    assert!(exp_wg.content.contains("MTU = 1220\n"));
    assert!(!exp_wg.content.contains("Jc ="));

    for bad_req in [
        ExportRequest {
            endpoint: format!(" {P9WARP_ENDPOINT_A} "),
            colo: String::new(),
            protocol: String::new(),
            mtu: 0,
            awg: None,
        },
        ExportRequest {
            endpoint: P9WARP_ENDPOINT_A.to_owned(),
            colo: String::new(),
            protocol: String::new(),
            mtu: 575,
            awg: None,
        },
        ExportRequest {
            endpoint: P9WARP_ENDPOINT_A.to_owned(),
            colo: String::new(),
            protocol: String::new(),
            mtu: 1501,
            awg: None,
        },
        ExportRequest {
            endpoint: P9WARP_ENDPOINT_A.to_owned(),
            colo: String::new(),
            protocol: "masque".to_owned(),
            mtu: 0,
            awg: None,
        },
    ] {
        let err = WarpService::export_conf(&data, &bad_req, 1).expect_err("bad export rejected");
        assert!(matches!(err, FreeVpnError::InvalidInput(_)));
        assert_eq!(err.http_status(), 400);
    }

    let empty_data = ModuleData::default();
    let no_acct = WarpService::export_conf(
        &empty_data,
        &ExportRequest {
            endpoint: P9WARP_ENDPOINT_A.to_owned(),
            colo: String::new(),
            protocol: String::new(),
            mtu: 0,
            awg: None,
        },
        1,
    )
    .expect_err("export without account");
    assert!(matches!(no_acct, FreeVpnError::NoAccount(_)));
    assert_eq!(no_acct.http_status(), 409);

    let mk_tun = |mode: TargetMode, id: &str, name: &str| TunnelRef {
        mode,
        id: id.to_owned(),
        name: name.to_owned(),
        iface: format!("if-{id}"),
        endpoint: P9WARP_ENDPOINT_A.to_owned(),
        address_v4: DEFAULT_TUNNEL_IPV4.to_owned(),
        local_public_key: String::new(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    };
    let mut dir = P9WarpFakeDir {
        tunnels: vec![
            mk_tun(TargetMode::Native, "n2", "WARP Z"),
            mk_tun(TargetMode::Kernel, "k2", "WARP B"),
            mk_tun(TargetMode::Native, "n1", "WARP A"),
            mk_tun(TargetMode::Kernel, "k1", "WARP A"),
        ],
        ..P9WarpFakeDir::default()
    };
    let snap = list_targets(&dir).expect("list_targets");
    let got_ids: Vec<&str> = snap.targets.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(got_ids, ["k1", "k2", "n1", "n2"]);

    // Native + WG rejected in prepare_swap; whitespace endpoint rejected; foreign tunnel rejected (403).
    let native_wg_err = WarpService::prepare_swap(
        &data,
        &dir,
        &ApplyRequest {
            action: "swap".to_owned(),
            endpoint: P9WARP_ENDPOINT_B.to_owned(),
            colo: String::new(),
            mode: TargetMode::Native,
            target_id: "n1".to_owned(),
            name: String::new(),
            address_v4: String::new(),
            protocol: "wg".to_owned(),
            awg: None,
            enable_autopilot: false,
            filters: None,
            reuse_account: false,
        },
        1,
        P9WARP_NOW_UNIX,
    )
    .expect_err("native + wg rejected");
    assert_eq!(native_wg_err.code(), "freevpn.incompatible_protocol");
    assert_eq!(native_wg_err.http_status(), 400);

    let ws_ep_err = WarpService::prepare_swap(
        &data,
        &dir,
        &ApplyRequest {
            action: "swap".to_owned(),
            endpoint: format!(" {P9WARP_ENDPOINT_B} "),
            colo: String::new(),
            mode: TargetMode::Kernel,
            target_id: "k1".to_owned(),
            name: String::new(),
            address_v4: String::new(),
            protocol: "awg".to_owned(),
            awg: None,
            enable_autopilot: false,
            filters: None,
            reuse_account: false,
        },
        1,
        P9WARP_NOW_UNIX,
    )
    .expect_err("whitespace endpoint rejected in prepare_swap");
    assert_eq!(ws_ep_err.http_status(), 400);

    let foreign_err = WarpService::prepare_swap(
        &data,
        &dir,
        &ApplyRequest {
            action: "swap".to_owned(),
            endpoint: P9WARP_ENDPOINT_B.to_owned(),
            colo: String::new(),
            mode: TargetMode::Kernel,
            target_id: "k2".to_owned(),
            name: String::new(),
            address_v4: String::new(),
            protocol: "awg".to_owned(),
            awg: None,
            enable_autopilot: false,
            filters: None,
            reuse_account: false,
        },
        1,
        P9WARP_NOW_UNIX,
    )
    .expect_err("foreign tunnel swap rejected");
    assert_eq!(foreign_err.code(), "freevpn.not_owned");
    assert_eq!(foreign_err.http_status(), 403);

    dir.list_error = Some("core down".to_owned());
    let list_err = list_targets(&dir).expect_err("list_targets propagates error");
    assert_eq!(list_err.http_status(), 502);
}
