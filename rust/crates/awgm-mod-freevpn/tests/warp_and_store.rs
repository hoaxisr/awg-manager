//! Тесты P2 для хранилища (`store`) и провайдера Cloudflare WARP (`warp`):
//! B1–B19, B26–B27, B37–B48, B62–B63, B66.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use awgm_mod_freevpn::error::{FreeVpnError, exit_code};
use awgm_mod_freevpn::proton::{
    ProtonAccount, ProtonImportRequest, ProtonSecrets, ProtonService, ProtonSource,
};
use awgm_mod_freevpn::scanner::select_scan_account_for_route;
use awgm_mod_freevpn::store::{
    DATA_SCHEMA_VERSION, PendingOpKind, PendingTunnelOp, StoreLoadError, decode_module_data,
    encode_module_data,
};
use support::{FileDataBackend, MemoryDataBackend, TempDirGuard, TestStore};
use awgm_mod_freevpn::warp::{
    API_BASE_ALT, API_BASE_PRIMARY, AccountMeta, ApplyRequest, AwgParams, CloudflareApiError,
    ConfOptions, CreateContext, DEFAULT_TUNNEL_IPV4, ExportRequest, FreeVpnConfig, LicenseWarning,
    MAX_IMPORT_BYTES, ObfuscationSource, PendingOpOutcome, Profile, ProfileMode, Protocol,
    ProviderKind, RegisterRequest, SwapExecError, SwapOptions, TargetMode, TokenOrigin,
    TunnelAccount, TunnelDirectory, TunnelKeyRef, TunnelRef, WARP_PEER_PUBLIC_KEY, WarpAccount,
    WarpApiClient,
    WarpService, alt_api_base_for, apply_license_meta, build_conf, build_conf_with_options,
    cps_to_raw, derive_warp_tunnel_name, endpoint_ipv4, ensure_signature, fit_signature,
    is_disallowed_ip, is_disallowed_relay_ip, keypair_from_secret_bytes, list_targets,
    normalize_config, normalize_content_padding, normalize_relay_base_url, normalize_tunnel_ipv4,
    parse_account_import, parse_registration_response, parse_registration_response_with_patch,
    pick_non_colliding_ipv4, public_key_of, recover_pending_ops, redact_url_credentials,
    sanitize_conf_name, sanitize_proxy_error, should_carry_license, should_send_existing_token,
    valid_endpoint, validate_override_awg,
};

fn synth_secret(tag: u8) -> [u8; 32] {
    let mut b = [tag; 32];
    b[0] = tag.wrapping_add(17);
    b[31] = tag.wrapping_add(53);
    b
}

struct FakeWarpApi {
    next_id: u32,
    rotate_err: Option<CloudflareApiError>,
    put_license_err: Option<CloudflareApiError>,
    put_license_meta: AccountMeta,
    fail_first_get_meta: Option<CloudflareApiError>,
    get_meta_err: Option<CloudflareApiError>,
    get_meta: AccountMeta,
    register_calls: usize,
    rotate_calls: usize,
    put_license_calls: usize,
    get_meta_calls: usize,
    deleted_ids: Vec<String>,
    last_relay_base: String,
    return_free_license_on_reg: bool,
}

impl Default for FakeWarpApi {
    fn default() -> Self {
        Self {
            next_id: 1,
            rotate_err: None,
            put_license_err: None,
            put_license_meta: AccountMeta {
                account_type: String::new(),
                warp_plus: true,
                license: String::new(),
                quota: 0,
                premium_data: 0,
            },
            fail_first_get_meta: None,
            get_meta_err: None,
            get_meta: AccountMeta {
                account_type: "unlimited".to_owned(),
                warp_plus: true,
                license: String::new(),
                quota: 100_000,
                premium_data: 100_000,
            },
            register_calls: 0,
            rotate_calls: 0,
            put_license_calls: 0,
            get_meta_calls: 0,
            deleted_ids: Vec::new(),
            last_relay_base: String::new(),
            return_free_license_on_reg: false,
        }
    }
}

impl WarpApiClient for FakeWarpApi {
    fn register_new(
        &mut self,
        pub_key: &str,
        priv_key: &str,
        relay_base: &str,
    ) -> Result<WarpAccount, CloudflareApiError> {
        self.register_calls += 1;
        self.last_relay_base = relay_base.to_owned();
        let id = format!("reg-synth-{}", self.next_id);
        let tok = format!("tok-synth-{}", self.next_id);
        self.next_id += 1;
        let lic = if self.return_free_license_on_reg {
            "free-random-lic-must-drop"
        } else {
            ""
        };
        let body = format!(
            r#"{{"id":"{id}","token":"{tok}","warp_enabled":true,"account":{{"account_type":"free","warp_plus":true,"license":"{lic}","quota":0}},"config":{{"client_id":"AQID","peers":[{{"public_key":"{WARP_PEER_PUBLIC_KEY}"}}],"interface":{{"addresses":{{"v4":"172.16.0.2","v6":"2606:4700:110::2"}}}}}}}}"#
        );
        parse_registration_response(body.as_bytes(), priv_key, pub_key, 1_700_000_000)
            .map_err(|e| CloudflareApiError::from_response(502, e.to_string().as_bytes(), false))
    }

    fn rotate_key(
        &mut self,
        existing: &WarpAccount,
        new_pub_key: &str,
        new_priv_key: &str,
    ) -> Result<WarpAccount, CloudflareApiError> {
        self.rotate_calls += 1;
        if let Some(err) = self.rotate_err.take() {
            return Err(err);
        }
        let mut next = existing.clone();
        next.private_key = new_priv_key.to_owned();
        next.public_key = new_pub_key.to_owned();
        Ok(next)
    }

    fn put_license(
        &mut self,
        _account: &WarpAccount,
        _license: &str,
    ) -> Result<AccountMeta, CloudflareApiError> {
        self.put_license_calls += 1;
        if let Some(err) = self.put_license_err.clone() {
            return Err(err);
        }
        Ok(self.put_license_meta.clone())
    }

    fn get_account_meta(&mut self, _account: &WarpAccount) -> Result<AccountMeta, CloudflareApiError> {
        self.get_meta_calls += 1;
        if let Some(err) = self.fail_first_get_meta.take() {
            return Err(err);
        }
        if let Some(err) = self.get_meta_err.clone() {
            return Err(err);
        }
        Ok(self.get_meta.clone())
    }

    fn delete_registration(&mut self, account: &WarpAccount) -> Result<(), CloudflareApiError> {
        self.deleted_ids.push(account.id.clone());
        Ok(())
    }
}

#[derive(Default)]
struct FakeTunnelDir {
    tunnels: BTreeMap<String, TunnelRef>,
    extra_keys: Vec<TunnelKeyRef>,
    used_ips: Vec<String>,
    obf_sources: Vec<ObfuscationSource>,
    list_error: Option<String>,
    create_error: Option<String>,
    swap_error: Option<String>,
    created_confs: Vec<(TargetMode, String, String)>,
    swaps: Vec<(TargetMode, String, String, SwapOptions)>,
    renames: Vec<(TargetMode, String, String)>,
    next_tun_id: u32,
}

impl FakeTunnelDir {
    fn insert_tunnel(&mut self, t: TunnelRef) {
        self.tunnels.insert(t.id.clone(), t);
    }
}

impl TunnelDirectory for FakeTunnelDir {
    fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
        if let Some(msg) = &self.list_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        Ok(self.tunnels.values().cloned().collect())
    }

    fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
        if let Some(msg) = &self.list_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        let mut out: Vec<TunnelKeyRef> = self
            .tunnels
            .values()
            .map(|t| TunnelKeyRef {
                mode: t.mode,
                id: t.id.clone(),
                name: t.name.clone(),
                local_public_key: t.local_public_key.clone(),
                protected: t.protected,
            })
            .collect();
        out.extend(self.extra_keys.clone());
        Ok(out)
    }

    fn get_tunnel(&self, mode: TargetMode, id: &str) -> Result<TunnelRef, FreeVpnError> {
        self.tunnels
            .get(id)
            .filter(|t| t.mode == mode)
            .cloned()
            .ok_or_else(|| FreeVpnError::InvalidInput(format!("туннель {id} не найден")))
    }

    fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError> {
        if let Some(msg) = &self.list_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        Ok(self.used_ips.clone())
    }

    fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError> {
        Ok(self.obf_sources.clone())
    }

    fn create_tunnel(
        &mut self,
        mode: TargetMode,
        name: &str,
        conf: &str,
    ) -> Result<TunnelRef, FreeVpnError> {
        if let Some(msg) = &self.create_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        self.next_tun_id += 1;
        let id = format!("t-warp-{}", self.next_tun_id);
        let priv_line = conf
            .lines()
            .find_map(|l| l.strip_prefix("PrivateKey = "))
            .unwrap_or("");
        let local_pub = public_key_of(priv_line).unwrap_or_default();
        let peer_pub = conf
            .lines()
            .find_map(|l| l.strip_prefix("PublicKey = "))
            .unwrap_or("")
            .to_owned();
        let endpoint = conf
            .lines()
            .find_map(|l| l.strip_prefix("Endpoint = "))
            .unwrap_or("")
            .to_owned();
        let address_v4 = conf
            .lines()
            .find_map(|l| l.strip_prefix("Address = "))
            .unwrap_or("")
            .to_owned();
        let created = TunnelRef {
            mode,
            id: id.clone(),
            name: name.to_owned(),
            iface: format!("awg{}", self.next_tun_id),
            endpoint,
            address_v4,
            local_public_key: local_pub,
            peer_public_key: peer_pub.clone(),
            is_warp: peer_pub == WARP_PEER_PUBLIC_KEY,
            is_proton: false,
            // B39: модуль НЕ включает и не запускает созданный туннель.
            running: false,
            protected: false,
            protect_reason: String::new(),
        };
        self.created_confs
            .push((mode, name.to_owned(), conf.to_owned()));
        self.tunnels.insert(id, created.clone());
        Ok(created)
    }

    fn swap_endpoint(
        &mut self,
        mode: TargetMode,
        id: &str,
        endpoint: &str,
        opts: &SwapOptions,
    ) -> Result<(), FreeVpnError> {
        if let Some(msg) = &self.swap_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        if let Some(t) = self.tunnels.get_mut(id) {
            t.endpoint = endpoint.to_owned();
            if let Some(pk) = &opts.peer_public_key {
                t.peer_public_key = pk.clone();
            }
        }
        self.swaps
            .push((mode, id.to_owned(), endpoint.to_owned(), opts.clone()));
        Ok(())
    }

    fn rename_tunnel(
        &mut self,
        mode: TargetMode,
        id: &str,
        new_name: &str,
    ) -> Result<(), FreeVpnError> {
        if let Some(t) = self.tunnels.get_mut(id) {
            t.name = new_name.to_owned();
        }
        self.renames
            .push((mode, id.to_owned(), new_name.to_owned()));
        Ok(())
    }
}

// B1, B4, B66: регистрация на пустом слоте, бесплатная лицензия не сохраняется, карточка без секретов.
#[test]
fn b1_b4_b66_register_empty_slot_and_free_license_not_stored() {
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("открывается");
    let mut api = FakeWarpApi {
        return_free_license_on_reg: true,
        ..FakeWarpApi::default()
    };
    let tunnels = FakeTunnelDir::default();

    let outcome = store
        .try_update(|d| {
            WarpService::register_account(
                d,
                &mut api,
                &tunnels,
                &RegisterRequest::default(),
                synth_secret(1),
            )
        })
        .expect("регистрация проходит");
    let card = outcome.account;

    assert_eq!(api.register_calls, 1);
    assert!(!card.warp_plus);
    assert_eq!(card.account_type, "free");
    assert!(card.has_token);
    assert!(store.data().account.as_ref().unwrap().license.is_empty());

    // B66: в JSON публичной карточки нет секретных полей.
    let json = serde_json::to_string(&card).expect("сериализуется");
    for forbidden in ["token\":", "privateKey", "license\":", "tok-synth"] {
        assert!(!json.contains(forbidden), "утечка секрета в JSON: {json}");
    }
    // В Debug внутренней структуры и запросов секреты замаскированы.
    let dbg = format!("{:?}", store.data().account.as_ref().unwrap());
    assert!(!dbg.contains("tok-synth-1"));
    assert!(dbg.contains("<redacted>"));

    let mut req_secret = RegisterRequest::default();
    req_secret.proxy_url = "socks5://alice:superpass123@192.168.1.2:1080".to_owned();
    let req_dbg = format!("{req_secret:?}");
    assert!(!req_dbg.contains("superpass123"));

    let mut meta_secret = AccountMeta::default();
    meta_secret.license = "SECRET-LIC-XYZ".to_owned();
    let meta_dbg = format!("{meta_secret:?}");
    assert!(!meta_dbg.contains("SECRET-LIC-XYZ"));
}

// B2: некорректный ответ API Cloudflare отклоняется и не меняет хранилище.
#[test]
fn b2_rejects_malformed_registration_responses() {
    let (priv_k, pub_k) = keypair_from_secret_bytes(synth_secret(2));
    let good_key = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [7u8; 32]);
    let cases = [
        r#"{"id":"","token":"t"}"#.to_owned(),
        r#"{"id":"abc-1","token":""}"#.to_owned(),
        format!(r#"{{"id":"a/../x","token":"t","config":{{"client_id":"AQID","peers":[{{"public_key":"{good_key}"}}]}}}}"#),
        format!(r#"{{"id":"abc-1","token":"t","config":{{"client_id":"AQ","peers":[{{"public_key":"{good_key}"}}]}}}}"#),
        r#"{"id":"abc-1","token":"t","config":{"client_id":"AQID","peers":[{"public_key":"AAAA\nEndpoint = 1"}]}}"#.to_owned(),
        r#"{"id":"abc-1","token":"t","config":{"interface":{"addresses":{"v4":"172.16.0.2\nDNS = 1"}}}}"#.to_owned(),
        r#"{"id":"abc-1","token":"t","config":{"interface":{"addresses":{"v6":"not-v6"}}}}"#.to_owned(),
    ];
    for body in cases {
        assert!(
            parse_registration_response(body.as_bytes(), &priv_k, &pub_k, 100).is_err(),
            "битый ответ принят: {body}"
        );
    }

    // Перевод строки внутри base64 канонизируется.
    let split_peer = format!("{}\\n{}", &good_key[..10], &good_key[10..]);
    let split_body = format!(
        r#"{{"id":"abc-1","token":"t","config":{{"client_id":"AQID","peers":[{{"public_key":"{split_peer}"}}]}}}}"#
    );
    let parsed = parse_registration_response(split_body.as_bytes(), &priv_k, &pub_k, 100)
        .expect("канонизация проходит");
    assert_eq!(parsed.peer_public_key, good_key);
    assert!(!parsed.peer_public_key.contains('\n'));
}

// B3, B4, B5: force=false без сети, force=true ротация и fallback при 404, перенос платной лицензии и откат при ошибке.
#[test]
fn b3_b4_b5_register_force_rotation_404_and_license_carry_rollback() {
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("открывается");
    let mut api = FakeWarpApi::default();
    let tunnels = FakeTunnelDir::default();

    let first = store
        .try_update(|d| {
            WarpService::register_account(
                d,
                &mut api,
                &tunnels,
                &RegisterRequest::default(),
                synth_secret(10),
            )
        })
        .expect("первая регистрация")
        .account;

    // Задаём custom_ipv4 и платную лицензию.
    store
        .try_update(|d| WarpService::set_address(d, &tunnels, "172.16.0.9/32"))
        .expect("адрес");
    store
        .try_update(|d| WarpService::set_license(d, &mut api, "PAID-SYNTH-KEY-01"))
        .expect("лицензия");

    // force=false возвращает текущий без сети.
    let mut no_force = RegisterRequest::default();
    no_force.force = false;
    let same = store
        .try_update(|d| {
            WarpService::register_account(d, &mut api, &tunnels, &no_force, synth_secret(11))
        })
        .expect("без сети")
        .account;
    assert_eq!(same.id, first.id);
    assert_eq!(api.register_calls, 1);
    assert_eq!(api.rotate_calls, 0);

    // B5: ротация возвращает 404 → новая регистрация, но перенос лицензии падает → старый аккаунт сохранён!
    api.rotate_err = Some(CloudflareApiError::from_response(404, b"not found", false));
    api.put_license_err = Some(CloudflareApiError::from_response(
        400,
        br#"{"errors":[{"code":1014,"message":"too many devices"}]}"#,
        true,
    ));
    let mut force_req = RegisterRequest::default();
    force_req.force = true;
    let err = store
        .try_update(|d| {
            WarpService::register_account(d, &mut api, &tunnels, &force_req, synth_secret(12))
        })
        .expect_err("перенос лицензии должен отменить замену");
    assert_eq!(err.code(), "freevpn.license_device_limit");
    assert_eq!(store.data().account.as_ref().unwrap().id, first.id);
    assert_eq!(store.data().account.as_ref().unwrap().address_v4, "172.16.0.9");
    assert_eq!(api.deleted_ids.len(), 1); // временная регистрация удалена

    // B3/B4: теперь перенос лицензии успешен, custom_ipv4 сохранён.
    api.rotate_err = Some(CloudflareApiError::from_response(404, b"not found", false));
    api.put_license_err = None;
    let outcome = store
        .try_update(|d| {
            WarpService::register_account(d, &mut api, &tunnels, &force_req, synth_secret(13))
        })
        .expect("перевыпуск успешен");
    WarpService::retire_account(&mut api, outcome.retired_account.as_ref());
    let replaced = outcome.account;
    assert_ne!(replaced.id, first.id);
    assert!(replaced.warp_plus);
    assert_eq!(replaced.address_v4, "172.16.0.9");
}

// B6, B7: relay URL нормализация без раскрытия URL, фильтрация локальных/CGNAT IP, редакция proxy паролей, alt_host.
#[test]
fn b6_b7_relay_policy_ip_guard_and_proxy_redaction() {
    assert_eq!(
        normalize_relay_base_url("https://relay.example.com/").unwrap(),
        "https://relay.example.com/v0a4005"
    );
    assert_eq!(
        normalize_relay_base_url("https://relay.example.com/custom/v0a4005/").unwrap(),
        "https://relay.example.com/custom/v0a4005"
    );
    assert!(!should_send_existing_token("https://relay.example.com"));
    assert!(should_send_existing_token(""));

    let secret_relay = "https://user:supersecret@relay.example.com/path?a=1";
    let err = normalize_relay_base_url(secret_relay).expect_err("должен отклонить userinfo/query");
    let msg = err.to_string();
    assert!(!msg.contains("supersecret"), "утечка в ошибке: {msg}");
    assert!(!msg.contains("relay.example.com"), "URL раскрыт в ошибке: {msg}");

    for bad in [
        "http://relay.example.com",
        "https://localhost/v0a4005",
        "https://sub.localhost/v0a4005",
        "https://127.0.0.1/v0a4005",
        "https://10.0.0.1/v0a4005",
        "https://100.64.0.1/v0a4005",
        "https://169.254.169.254/v0a4005",
        "https://[::1]/v0a4005",
    ] {
        assert!(
            normalize_relay_base_url(bad).is_err(),
            "запрещённый relay принят: {bad}"
        );
    }

    assert!(is_disallowed_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))));
    assert!(!is_disallowed_ip(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
    assert!(is_disallowed_relay_ip(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
    assert!(is_disallowed_relay_ip(IpAddr::V4(Ipv4Addr::new(100, 100, 1, 1))));
    assert!(is_disallowed_relay_ip(IpAddr::V6(
        "::ffff:10.0.0.1".parse::<Ipv6Addr>().unwrap()
    )));
    assert!(!is_disallowed_relay_ip(IpAddr::V4(Ipv4Addr::new(162, 159, 192, 1))));

    let raw_proxy = "socks5://alice:s3cr3tPass@192.168.1.2:1080";
    assert_eq!(
        redact_url_credentials(raw_proxy),
        "socks5://alice:xxxxx@192.168.1.2:1080"
    );
    let sanitized = sanitize_proxy_error(
        &format!("dial failed via {raw_proxy}: auth s3cr3tPass rejected for alice:s3cr3tPass"),
        raw_proxy,
    );
    assert!(!sanitized.contains("s3cr3tPass"));

    // alt_host независим от переопределения основного хоста и отключается при custom relay.
    assert_eq!(
        alt_api_base_for("https://custom-primary.test", "", API_BASE_ALT).as_deref(),
        Some(API_BASE_ALT)
    );
    assert_eq!(
        alt_api_base_for(API_BASE_PRIMARY, "https://relay.example.com", API_BASE_ALT),
        None
    );
}

// B8, B9, B10: импорт JSON/TOML/.conf, канонизация ключей, отклонение враждебных полей, tokenless guard.
#[test]
fn b8_b9_b10_account_import_formats_hostile_and_tokenless() {
    let (priv_k, want_pub) = keypair_from_secret_bytes(synth_secret(20));

    // 1. JSON с account_type="free" и warp_plus=true не должен стать WARP+.
    let raw_json = format!(
        r#"{{"id":"dev-json-1","token":"tok-json-1","private_key":"{priv_k}","peer_public_key":"{WARP_PEER_PUBLIC_KEY}","address_v4":"172.16.0.5","address_v6":"2606:4700:110::5","client_id":"AQID","account_type":"free","warp_plus":true}}"#
    );
    let a1 = parse_account_import(&raw_json, 100).expect("JSON импорт");
    assert_eq!(a1.public_key, want_pub);
    assert_eq!(a1.address_v4, "172.16.0.5");
    assert_eq!(a1.reserved(), [1, 2, 3]);
    assert!(a1.has_token);
    assert!(!a1.warp_plus);

    // 2. TOML (wgcf-account.toml).
    let raw_toml = format!(
        "device_id = 'wgcf-dev-1'\naccess_token = 'wgcf-tok-1'\nprivate_key = '{priv_k}'\nlicense_key = 'lic-toml-1'\n"
    );
    let a2 = parse_account_import(&raw_toml, 100).expect("TOML импорт");
    assert_eq!(a2.id, "wgcf-dev-1");
    assert!(a2.has_token);
    assert!(should_carry_license(Some(&a2))); // B11: imported с license без tier переносится

    // 3. .conf без токена.
    let raw_conf = format!(
        "[Interface]\nPrivateKey = {priv_k} # comment\nAddress = 172.16.0.12/32, 2606:4700:110::12/128\n# Reserved = 10, 20, 30\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n"
    );
    let a3 = parse_account_import(&raw_conf, 100).expect(".conf импорт");
    assert!(!a3.has_token);
    assert!(a3.id.starts_with("imported-"));
    assert_eq!(a3.reserved(), [10, 20, 30]);

    // Канонизация base64 с \r\n.
    let split_priv = format!("{}\\r\\n{}", &priv_k[..4], &priv_k[4..]);
    let split_json = format!(r#"{{"private_key":"{split_priv}"}}"#);
    let a4 = parse_account_import(&split_json, 100).expect("канонизация");
    assert_eq!(a4.private_key, priv_k);
    assert!(!a4.private_key.contains('\r'));

    // B9: враждебные и битые входы отклоняются с 400.
    for bad in [
        "   \n ",
        "just random text",
        "[Interface]\nPrivateKey = not-base64!\n",
        r#"{"private_key":"AQID"}"#,
        &format!(r#"{{"private_key":"{priv_k}","id":"../reg/x"}}"#),
        &format!(r#"{{"private_key":"{priv_k}","id":"a?b=c"}}"#),
        &format!(r#"{{"private_key":"{priv_k}","address_v6":"fe80::1%eth0"}}"#),
        &format!(r#"{{"private_key":"{priv_k}","address_v6":"1.2.3.4"}}"#),
        &format!(r#"{{"private_key":"{priv_k}","reserved":[1,2,300]}}"#),
        &format!(r#"{{"private_key":"{priv_k}","client_id":"AQIDBA=="}}"#),
    ] {
        let err = parse_account_import(bad, 100).expect_err("должен отклонить");
        assert_eq!(err.http_status(), 400, "ожидался 400 для {bad}");
    }

    // B10: импорт .conf без токена позволяет export, но блокирует set_license с freevpn.token_required.
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeWarpApi::default();
    let tunnels = FakeTunnelDir::default();
    let imp = store
        .try_update(|d| WarpService::import_account(d, &tunnels, &raw_conf, 100))
        .expect("импорт");
    WarpService::retire_account(&mut api, imp.retired_account.as_ref());
    let lic_err = store
        .try_update(|d| WarpService::set_license(d, &mut api, "SOME-KEY"))
        .expect_err("без токена нельзя");
    assert_eq!(lic_err.code(), "freevpn.token_required");
    assert_eq!(lic_err.http_status(), 409);
}

// B11, B12: двухфазное восстановление лицензии, ошибки лицензии только для license-запроса, откат при сбое диска.
#[test]
fn b11_b12_license_two_phase_error_mapping_and_storage_rollback() {
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeWarpApi::default();
    let tunnels = FakeTunnelDir::default();
    store
        .try_update(|d| {
            WarpService::register_account(
                d,
                &mut api,
                &tunnels,
                &RegisterRequest::default(),
                synth_secret(30),
            )
        })
        .expect("reg");

    // PUT прошёл, GET упал, а PUT не дал однозначный account_type → license_unverified=true.
    api.get_meta_err = Some(CloudflareApiError::from_response(503, b"down", false));
    let card = store
        .try_update(|d| WarpService::set_license(d, &mut api, "KEY-2PHASE"))
        .expect("2phase");
    assert!(card.license_unverified);
    assert!(!card.warp_plus);
    assert_eq!(store.data().account.as_ref().unwrap().license, "KEY-2PHASE");

    // Ошибка 1046 распознаётся как invalid_license только при is_license_request=true.
    let cf_lic_err = CloudflareApiError::from_response(
        400,
        br#"{"errors":[{"code":1046,"message":"Invalid license"}]}"#,
        true,
    );
    assert_eq!(cf_lic_err.to_domain_error().code(), "freevpn.invalid_license");
    let cf_non_lic = CloudflareApiError::from_response(
        400,
        br#"{"errors":[{"code":1046,"message":"Invalid license"}]}"#,
        false,
    );
    assert_eq!(cf_non_lic.to_domain_error().code(), "freevpn.upstream_error");

    // B12: при сбое записи диска прежнее состояние не меняется.
    api.get_meta_err = None;
    store.backend_mut().fail_next_save = Some("disk full".to_owned());
    let save_err = store
        .try_update(|d| WarpService::set_license(d, &mut api, "KEY-NEW"))
        .expect_err("ошибка записи");
    assert_eq!(save_err.code(), "freevpn.storage_error");
    assert_eq!(store.data().account.as_ref().unwrap().license, "KEY-2PHASE");

    // Проверка fail-closed apply_license_meta: без подтверждающего GET даже однозначный PUT
    // оставляет license_unverified=true, а подтверждённый GET фиксирует warp_plus.
    let mut acct = store.data().account.clone().unwrap();
    let put_limited = AccountMeta {
        account_type: "limited".to_owned(),
        warp_plus: true,
        license: String::new(),
        quota: 500,
        premium_data: 0,
    };
    apply_license_meta(&mut acct, "KEY-DEF", &put_limited, None);
    assert!(!acct.warp_plus);
    assert!(acct.license_unverified);
    assert!(acct.account_type.is_empty());

    let empty_get = AccountMeta::default();
    apply_license_meta(&mut acct, "KEY-DEF", &put_limited, Some(&empty_get));
    assert!(!acct.warp_plus);
    assert!(acct.license_unverified);
    assert!(acct.account_type.is_empty());

    apply_license_meta(&mut acct, "KEY-DEF", &AccountMeta::default(), Some(&put_limited));
    assert!(acct.warp_plus);
    assert!(!acct.license_unverified);
    assert_eq!(acct.account_type, "limited");
}

// B13, B14: настройка IPv4, сброс на 172.16.0.2, отказ для IPv6/занятого адреса/ошибки диска.
#[test]
fn b13_b14_address_normalization_and_used_ipv4_guard() {
    assert_eq!(normalize_tunnel_ipv4("172.16.0.5").unwrap(), "172.16.0.5");
    assert_eq!(normalize_tunnel_ipv4("172.16.0.5/32").unwrap(), "172.16.0.5");
    assert_eq!(normalize_tunnel_ipv4("172.16.0.5/24").unwrap(), "172.16.0.5/24");
    for bad in ["", "2606:4700::1", "0.0.0.0", "127.0.0.1", "169.254.1.1", "224.0.0.1", "255.255.255.255", "10.0.0.1/0"] {
        assert!(normalize_tunnel_ipv4(bad).is_err(), "принят невалидный адрес: {bad}");
    }
    assert_eq!(
        pick_non_colliding_ipv4("172.16.0.2", &["172.16.0.2/32".to_owned()], &[]),
        "172.16.0.3"
    );

    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeWarpApi::default();
    let mut tunnels = FakeTunnelDir::default();
    tunnels.used_ips.push("172.16.0.7/32".to_owned());
    store
        .try_update(|d| {
            WarpService::register_account(
                d,
                &mut api,
                &tunnels,
                &RegisterRequest::default(),
                synth_secret(35),
            )
        })
        .expect("reg");

    let busy = store
        .try_update(|d| WarpService::set_address(d, &tunnels, "172.16.0.7"))
        .expect_err("занятый адрес");
    assert_eq!(busy.code(), "freevpn.address_in_use");
    assert_eq!(busy.http_status(), 409);

    let updated = store
        .try_update(|d| WarpService::set_address(d, &tunnels, "172.16.0.8/32"))
        .expect("ok");
    assert_eq!(updated.address_v4, "172.16.0.8");

    // Пустая строка сбрасывает на адрес по умолчанию.
    let reset = store
        .try_update(|d| WarpService::set_address(d, &tunnels, ""))
        .expect("reset");
    assert_eq!(reset.address_v4, DEFAULT_TUNNEL_IPV4);
}

// B15, B16, B17, B18, B19, B39, B40, B41, B42: создание/подмена туннелей, reuse_account, key-in-use fail-closed, protected/foreign.
#[test]
fn b15_to_b19_and_b39_to_b42_apply_key_guards_and_ownership() {
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeWarpApi::default();
    let mut tunnels = FakeTunnelDir::default();

    store
        .try_update(|d| {
            WarpService::register_account(
                d,
                &mut api,
                &tunnels,
                &RegisterRequest::default(),
                synth_secret(40),
            )
        })
        .expect("reg");
    let primary_pub = store.data().account.as_ref().unwrap().public_key.clone();

    // B16/B39: create с reuse_account=false регистрирует отдельный аккаунт, не перезаписывает основной,
    // добавляет в owned и tunnel_accounts, не включает туннель.
    let res1 = store
        .try_update(|d| {
            WarpService::apply(
                d,
                &mut api,
                &mut tunnels,
                &ApplyRequest {
                    action: "create".to_owned(),
                    endpoint: "162.159.192.1:2408".to_owned(),
                    colo: "HEL".to_owned(),
                    mode: TargetMode::Kernel,
                    target_id: String::new(),
                    name: "WARP".to_owned(),
                    address_v4: String::new(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: true,
                    filters: None,
                    reuse_account: false,
                },
                None,
                synth_secret(41),
                10,
            )
        })
        .expect("create 1");
    assert_eq!(res1.name, "WARP HEL");
    assert!(!res1.profile_id.is_empty());
    assert!(!res1.account_reused);
    assert!(store.is_owned(&res1.tunnel_id));
    assert_eq!(store.data().account.as_ref().unwrap().public_key, primary_pub);
    assert_eq!(store.data().tunnel_accounts.len(), 1);
    assert!(!tunnels.tunnels.get(&res1.tunnel_id).unwrap().running);

    // B16/B40: при сбое POST /tunnels временная регистрация отбрасывается.
    tunnels.create_error = Some("core unreachable".to_owned());
    let fail_create = store
        .try_update(|d| {
            WarpService::apply(
                d,
                &mut api,
                &mut tunnels,
                &ApplyRequest {
                    action: "create".to_owned(),
                    endpoint: "162.159.192.2:2408".to_owned(),
                    colo: String::new(),
                    mode: TargetMode::Kernel,
                    target_id: String::new(),
                    name: "WARP".to_owned(),
                    address_v4: String::new(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                    reuse_account: false,
                },
                None,
                synth_secret(42),
                11,
            )
        })
        .expect_err("должен отказать");
    assert_eq!(fail_create.http_status(), 502);
    assert_eq!(api.deleted_ids.len(), 1);
    tunnels.create_error = None;

    // B17: reuse_account=true запрещён, пока этим ключом идёт скан.
    let scan_conflict = store
        .try_update(|d| {
            WarpService::apply(
                d,
                &mut api,
                &mut tunnels,
                &ApplyRequest {
                    action: "create".to_owned(),
                    endpoint: "162.159.192.3:2408".to_owned(),
                    colo: String::new(),
                    mode: TargetMode::Kernel,
                    target_id: String::new(),
                    name: "WARP".to_owned(),
                    address_v4: String::new(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                    reuse_account: true,
                },
                Some(&primary_pub),
                synth_secret(43),
                12,
            )
        })
        .expect_err("ключ занят сканером");
    assert_eq!(scan_conflict.code(), "freevpn.key_in_use");

    // B17: офлайн reuse_account=true позволяет создать ровно 1 туннель без обращения к API.
    let reg_before = api.register_calls;
    let res2 = store
        .try_update(|d| {
            WarpService::apply(
                d,
                &mut api,
                &mut tunnels,
                &ApplyRequest {
                    action: "create".to_owned(),
                    endpoint: "162.159.192.3:2408".to_owned(),
                    colo: String::new(),
                    mode: TargetMode::Kernel,
                    target_id: String::new(),
                    name: "WARP Offline".to_owned(),
                    address_v4: String::new(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                    reuse_account: true,
                },
                None,
                synth_secret(44),
                13,
            )
        })
        .expect("reuse 1");
    assert!(res2.account_reused);
    assert_eq!(api.register_calls, reg_before);

    // Второй туннель на том же ключе запрещён (B17).
    let second_reuse = store
        .try_update(|d| {
            WarpService::apply(
                d,
                &mut api,
                &mut tunnels,
                &ApplyRequest {
                    action: "create".to_owned(),
                    endpoint: "162.159.192.4:2408".to_owned(),
                    colo: String::new(),
                    mode: TargetMode::Kernel,
                    target_id: String::new(),
                    name: "WARP Offline 2".to_owned(),
                    address_v4: String::new(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                    reuse_account: true,
                },
                None,
                synth_secret(45),
                14,
            )
        })
        .expect_err("второй туннель на том же ключе");
    assert_eq!(second_reuse.code(), "freevpn.key_in_use");

    // B15/B18: удаление и перевыпуск заблокированы, пока ключ занят туннелем.
    assert_eq!(
        store
            .try_update(|d| WarpService::delete_account(d, &tunnels))
            .expect_err("ключ занят")
            .code(),
        "freevpn.key_in_use"
    );

    // B19: ошибка списка туннелей → fail-closed.
    tunnels.list_error = Some("ndms down".to_owned());
    assert_eq!(
        store
            .try_update(|d| WarpService::delete_account(d, &tunnels))
            .expect_err("fail-closed")
            .http_status(),
        502
    );
    // B44: targets возвращает ошибку 502, а не пустой список.
    assert_eq!(
        list_targets(&tunnels).expect_err("502").http_status(),
        502
    );
    tunnels.list_error = None;

    // B41/B42: swap для чужого туннеля → 403 not_owned; native + wg → 400 incompatible_protocol.
    tunnels.insert_tunnel(TunnelRef {
        mode: TargetMode::Native,
        id: "foreign-1".to_owned(),
        name: "Foreign WARP".to_owned(),
        iface: "nwg9".to_owned(),
        endpoint: "162.159.192.9:2408".to_owned(),
        address_v4: "172.16.0.9".to_owned(),
        local_public_key: "other-pub".to_owned(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    let foreign_err = store
        .try_update(|d| {
            WarpService::apply(
                d,
                &mut api,
                &mut tunnels,
                &ApplyRequest {
                    action: "swap".to_owned(),
                    endpoint: "162.159.193.1:2408".to_owned(),
                    colo: "FRA".to_owned(),
                    mode: TargetMode::Native,
                    target_id: "foreign-1".to_owned(),
                    name: String::new(),
                    address_v4: String::new(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                    reuse_account: false,
                },
                None,
                synth_secret(46),
                15,
            )
        })
        .expect_err("чужой туннель");
    assert_eq!(foreign_err.http_status(), 403);
    assert_eq!(foreign_err.code(), "freevpn.not_owned");

    let native_wg_err = store
        .try_update(|d| {
            WarpService::apply(
                d,
                &mut api,
                &mut tunnels,
                &ApplyRequest {
                    action: "swap".to_owned(),
                    endpoint: "162.159.193.1:2408".to_owned(),
                    colo: String::new(),
                    mode: TargetMode::Native,
                    target_id: res1.tunnel_id.clone(),
                    name: String::new(),
                    address_v4: String::new(),
                    protocol: "wg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                    reuse_account: false,
                },
                None,
                synth_secret(47),
                16,
            )
        })
        .expect_err("native + wg");
    assert_eq!(native_wg_err.code(), "freevpn.incompatible_protocol");
    assert_eq!(native_wg_err.http_status(), 400);

    // B41: swap на собственном kernel с protocol="wg" очищает AWG и переименовывает при auto_rename=true.
    let swapped = store
        .try_update(|d| {
            WarpService::apply(
                d,
                &mut api,
                &mut tunnels,
                &ApplyRequest {
                    action: "swap".to_owned(),
                    endpoint: "162.159.193.5:2408".to_owned(),
                    colo: "FRA".to_owned(),
                    mode: TargetMode::Kernel,
                    target_id: res1.tunnel_id.clone(),
                    name: String::new(),
                    address_v4: String::new(),
                    protocol: "wg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                    reuse_account: false,
                },
                None,
                synth_secret(48),
                17,
            )
        })
        .expect("swap ok");
    assert_eq!(swapped.name, "WARP FRA");
    let (_, _, _, swap_opts) = tunnels.swaps.last().unwrap();
    assert_eq!(swap_opts.protocol, Some(Protocol::Wg));
    assert!(swap_opts.awg.is_none());

    // B41: auto_rename=false пропускает переименование.
    let mut cfg = store.data().config.clone();
    cfg.auto_rename = false;
    store
        .try_update(|d| WarpService::save_config(d, None, cfg, 18))
        .expect("save cfg");
    let swapped2 = store
        .try_update(|d| {
            WarpService::apply(
                d,
                &mut api,
                &mut tunnels,
                &ApplyRequest {
                    action: "swap".to_owned(),
                    endpoint: "162.159.193.6:2408".to_owned(),
                    colo: "AMS".to_owned(),
                    mode: TargetMode::Kernel,
                    target_id: res1.tunnel_id.clone(),
                    name: String::new(),
                    address_v4: String::new(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                    reuse_account: false,
                },
                None,
                synth_secret(49),
                19,
            )
        })
        .expect("swap 2");
    assert_eq!(swapped2.name, "WARP FRA");
}

// B16: предупреждения при переносе платной лицензии на новый туннель (device_limit, invalid_key, free_tier).
#[test]
fn b16_apply_create_license_warnings() {
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeWarpApi::default();
    let mut tunnels = FakeTunnelDir::default();
    store
        .try_update(|d| {
            WarpService::register_account(
                d,
                &mut api,
                &tunnels,
                &RegisterRequest::default(),
                synth_secret(50),
            )
        })
        .expect("reg");
    store
        .try_update(|d| WarpService::set_license(d, &mut api, "PAID-LIC-1"))
        .expect("lic");

    api.put_license_err = Some(CloudflareApiError::from_response(
        400,
        br#"{"errors":[{"code":1014,"message":"device limit"}]}"#,
        true,
    ));
    let res = store
        .try_update(|d| {
            WarpService::apply(
                d,
                &mut api,
                &mut tunnels,
                &ApplyRequest {
                    action: "create".to_owned(),
                    endpoint: "162.159.192.10:2408".to_owned(),
                    colo: String::new(),
                    mode: TargetMode::Kernel,
                    target_id: String::new(),
                    name: "WARP".to_owned(),
                    address_v4: String::new(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                    reuse_account: false,
                },
                None,
                synth_secret(51),
                20,
            )
        })
        .expect("туннель всё равно создаётся с предупреждением");
    assert_eq!(res.warnings, vec![LicenseWarning::DeviceLimit]);
}

// B26, B27, B37, B38, B45: CPS, fitSignature, BuildConf AWG 3.0/3.1, конфиг single/multi, экспорт.
#[test]
fn b26_b27_b37_b38_b45_cps_signature_conf_config_and_export() {
    // B26: CPSToRaw, лимит 1500 байт и fitSignature.
    let raw = cps_to_raw("<b 0xdeadbeef><r 4><rc 3><rd 2><t><c>", 1_700_000_000, |b| {
        b.fill(0x21)
    })
    .expect("cps");
    assert_eq!(raw.len(), 4 + 4 + 3 + 2 + 4 + 4);
    assert_eq!(&raw[..4], &[0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(&raw[raw.len() - 4..], &[0, 0, 0, 0]);
    assert!(cps_to_raw("<r 1501>", 0, |_| {}).is_err());
    assert!(cps_to_raw("<unknown 1>", 0, |_| {}).is_err());

    let fitted = fit_signature(
        AwgParams {
            i1: "<b 0x0102><r 1300>".to_owned(),
            i2: "<b 0xabcd>".to_owned(),
            ..AwgParams::default()
        },
        1200,
        0,
        |b| b.fill(0x42),
    )
    .expect("fit");
    assert!(fitted.i1.starts_with("<b 0x0102"));
    assert_eq!(cps_to_raw(&fitted.i1, 0, |_| {}).unwrap().len(), 1200);
    assert_eq!(fitted.i2, "<b 0xabcd>");

    // B26: ContentPadding и валидация пакетов именованного override_awg.
    assert_eq!(normalize_content_padding("10-100").unwrap(), "10-100");
    assert_eq!(normalize_content_padding("32").unwrap(), "32");
    assert_eq!(normalize_content_padding("").unwrap(), "");
    assert!(normalize_content_padding("100-10").is_err());
    assert!(normalize_content_padding("70000").is_err());
    assert!(
        validate_override_awg(
            AwgParams {
                signature_profile: "quic_initial".to_owned(),
                i1: "<bad 1>".to_owned(),
                ..AwgParams::default()
            },
            1
        )
        .is_err()
    );

    // B27: BuildConf с AWG 3.0 и AWG 3.1 без привязки к версии прошивки.
    let (priv_k, pub_k) = keypair_from_secret_bytes(synth_secret(60));
    let acct = WarpAccount {
        id: "id-1".to_owned(),
        token: "tok".to_owned(),
        private_key: priv_k.clone(),
        public_key: pub_k,
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        address_v6: String::new(),
        client_id: String::new(),
        account_type: "free".to_owned(),
        warp_plus: false,
        license_unverified: false,
        has_token: true,
        imported: false,
        license: String::new(),
        created_at_unix: 0,
        token_origin: TokenOrigin::Official,
        api_route: None,
    };
    let mut awg = AwgParams {
        timing_jitter: true,
        content_padding: "10-100".to_owned(),
        random_trailers: true,
        disable_cookies: true,
        ..AwgParams::default()
    };
    ensure_signature(&mut awg, 7).expect("sig");
    let conf = build_conf(&acct, &awg, Protocol::Awg, "162.159.192.1:2408");
    for expected in [
        "S1 = 0",
        "S2 = 0",
        "H1 = 1",
        "H4 = 4",
        "ContentPaddingAddition = 10-100",
        "RekeyAfterTime = 100-120",
        "RandomTrailers = on",
        "DisableCookies = on",
        "PersistentKeepalive = 25-35",
    ] {
        assert!(conf.contains(expected), "в конфиге нет {expected}:\n{conf}");
    }
    let wg_conf = build_conf_with_options(
        &acct,
        &awg,
        Protocol::Wg,
        "162.159.192.1:2408",
        ConfOptions::default(),
    );
    assert!(!wg_conf.contains("S1 = 0"));
    assert!(wg_conf.contains("PersistentKeepalive = 25\n"));

    // B37/B38: single оставляет активным ровно один профиль; откат при ошибке записи; сохранение сигнатуры.
    let norm = normalize_config(FreeVpnConfig {
        profile_mode: ProfileMode::Single,
        active_profile_id: "p2".to_owned(),
        profiles: vec![
            Profile {
                id: "p1".to_owned(),
                name: "One".to_owned(),
                enabled: true,
                target_mode: TargetMode::Kernel,
                target_id: "t1".to_owned(),
                filters: Default::default(),
                provider: ProviderKind::Warp,
            },
            Profile {
                id: "p2".to_owned(),
                name: "Two".to_owned(),
                enabled: true,
                target_mode: TargetMode::Kernel,
                target_id: "t2".to_owned(),
                filters: Default::default(),
                provider: ProviderKind::Warp,
            },
        ],
        ..FreeVpnConfig::default()
    });
    assert!(!norm.profiles[0].enabled);
    assert!(norm.profiles[1].enabled);

    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let saved1 = store
        .try_update(|d| WarpService::save_config(d, None, FreeVpnConfig::default(), 1))
        .expect("s1");
    let sig1 = saved1.awg.i1.clone();
    assert!(!sig1.is_empty());

    // Тот же пресет с пустым I1 сохраняет прежнюю сигнатуру (B26).
    let mut same_preset = saved1.clone();
    same_preset.awg.i1.clear();
    let saved2 = store
        .try_update(|d| WarpService::save_config(d, None, same_preset, 2))
        .expect("s2");
    assert_eq!(saved2.awg.i1, sig1);

    // Смена домена перегенерирует сигнатуру (B26).
    let mut new_domain = saved2.clone();
    new_domain.awg.signature_domain = "example.org".to_owned();
    let saved3 = store
        .try_update(|d| WarpService::save_config(d, None, new_domain, 3))
        .expect("s3");
    assert_ne!(saved3.awg.i1, sig1);
    assert_eq!(saved3.awg.generated_domain, "example.org");

    // B38: ошибка диска не меняет память.
    store.backend_mut().fail_next_save = Some("io err".to_owned());
    let mut mutated = saved3.clone();
    mutated.auto_rename = false;
    assert_eq!(
        store
            .try_update(|d| WarpService::save_config(d, None, mutated, 4))
            .expect_err("500")
            .http_status(),
        500
    );
    assert!(store.data().config.auto_rename);

    // B45: явный экспорт содержит PrivateKey, при отсутствии аккаунта → 409.
    assert_eq!(
        WarpService::export_conf(
            store.data(),
            &ExportRequest {
                endpoint: "162.159.192.1:2408".to_owned(),
                colo: "HEL".to_owned(),
                protocol: "awg".to_owned(),
                mtu: 1280,
                awg: None,
            },
            1
        )
        .expect_err("no account")
        .code(),
        "freevpn.no_account"
    );
    store
        .update(|d| {
            d.account = Some(acct);
        })
        .expect("set acct");
    let exported = WarpService::export_conf(
        store.data(),
        &ExportRequest {
            endpoint: "162.159.192.1:2408".to_owned(),
            colo: "HEL".to_owned(),
            protocol: "awg".to_owned(),
            mtu: 1280,
            awg: None,
        },
        1,
    )
    .expect("export");
    assert_eq!(exported.filename, "warp-hel-awg.conf");
    assert!(exported.content.contains(&format!("PrivateKey = {priv_k}")));
    assert!(!format!("{exported:?}").contains(&priv_k));

    // B39/B20: имена и эндпоинты.
    assert_eq!(derive_warp_tunnel_name("WARP", "hel").as_deref(), Some("WARP HEL"));
    assert_eq!(derive_warp_tunnel_name("WARP HEL 2", "fra").as_deref(), Some("WARP FRA 2"));
    assert_eq!(derive_warp_tunnel_name("WARP Mom", "hel"), None);
    assert_eq!(derive_warp_tunnel_name("WARP VPN", "hel"), None);
    assert_eq!(sanitize_conf_name("WARP (Дом) #1!"), "WARP1");
    assert_eq!(sanitize_conf_name("только кириллица"), "warp");
    assert!(valid_endpoint("162.159.192.1:2408").is_ok());
    assert!(valid_endpoint("[2606:4700::1]:2408").is_ok());
    assert!(valid_endpoint("example.com:2408").is_err());
    assert!(valid_endpoint("162.159.192.1:0").is_err());
    assert_eq!(endpoint_ipv4("162.159.192.1:2408").as_deref(), Some("162.159.192.1"));
    assert_eq!(endpoint_ipv4("example.com:2408"), None);
}

// B47, B48, B62, B63: строгое хранилище, выход 78 на битый файл/неверную схему без изменения файла,
// откат истории/статистики при сбое диска, сверка owned и равные байты без лишней записи.
#[test]
fn b47_b48_b62_b63_store_strict_schema_no_quarantine_and_rollback() {
    let tmp = TempDirGuard::new("awgm-mod-freevpn-test-corrupt");
    let file = tmp.dir.join("freevpn.json");

    // 1. Битый JSON → код 78, файл не тронут и не перенесён в карантин (B63).
    let corrupt_bytes = b"{not valid json".to_vec();
    std::fs::write(&file, &corrupt_bytes).expect("write");
    let err = TestStore::open(FileDataBackend::new(&file))
        .expect_err("corrupt")
        .as_domain()
        .expect("domain error")
        .exit_code();
    assert_eq!(err, exit_code::CONFIG_ERROR);
    let err_dom = TestStore::open(FileDataBackend::new(&file)).expect_err("corrupt");
    assert!(matches!(
        err_dom.as_domain(),
        Some(StoreLoadError::CorruptJson { .. })
    ));
    assert_eq!(std::fs::read(&file).unwrap(), corrupt_bytes);

    // 2. Неизвестное поле → код 78, файл не тронут (B63, MODULES.md §5).
    let unknown_field = br#"{"schemaVersion":1,"legacyFrozen":true}"#.to_vec();
    std::fs::write(&file, &unknown_field).expect("write");
    let err = TestStore::open(FileDataBackend::new(&file)).expect_err("unknown field");
    assert_eq!(err.as_domain().expect("domain").exit_code(), 78);
    assert_eq!(std::fs::read(&file).unwrap(), unknown_field);

    // 3. Неподдерживаемая версия схемы → код 78, файл не тронут (B63).
    let future_schema = br#"{"schemaVersion":99}"#.to_vec();
    std::fs::write(&file, &future_schema).expect("write");
    let err = TestStore::open(FileDataBackend::new(&file)).expect_err("schema 99");
    assert_eq!(err.as_domain().expect("domain").exit_code(), 78);
    assert!(matches!(
        err.as_domain(),
        Some(StoreLoadError::UnsupportedSchema {
            found: 99,
            expected: DATA_SCHEMA_VERSION
        })
    ));
    assert_eq!(std::fs::read(&file).unwrap(), future_schema);

    // 4. Равные байты не переписываются; откат clear_history при ошибке записи (B47, B48).
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("empty");
    assert_eq!(store.backend().writes, 0);
    store
        .append_history(awgm_mod_freevpn::warp::SwapEvent {
            at_unix: 100,
            profile_id: "p1".to_owned(),
            profile_name: "WARP".to_owned(),
            target_mode: TargetMode::Kernel,
            target_id: "t1".to_owned(),
            reason: "down".to_owned(),
            old_endpoint: "162.159.192.1:2408".to_owned(),
            new_endpoint: "162.159.192.2:2408".to_owned(),
            colo: "HEL".to_owned(),
            loc: "FI".to_owned(),
            ping_ms: 25,
            ok: true,
            error: String::new(),
        })
        .expect("append");
    let writes_after_append = store.backend().writes;
    store.update(|_| {}).expect("noop update");
    assert_eq!(store.backend().writes, writes_after_append);

    store.backend_mut().fail_next_save = Some("ro fs".to_owned());
    assert!(store.clear_history().is_err());
    assert_eq!(store.data().history.len(), 1);
    store.clear_history().expect("clear ok");
    assert!(store.data().history.is_empty());

    // 5. B62: сверка owned удаляет ссылки на удалённые пользователем туннели.
    store
        .update(|d| {
            d.owned = vec!["t-alive".to_owned(), "t-deleted".to_owned()];
        })
        .expect("seed owned");
    let alive = BTreeSet::from(["t-alive".to_owned()]);
    store.reconcile_owned(&alive).expect("reconcile");
    assert_eq!(store.data().owned, vec!["t-alive".to_owned()]);
}

// B39, B41, B42, B62, B66: двухфазное безопасное обновление и создание WARP,
// запрет наложения pending_ops, строгий контроль владения в save_config и восстановление после сбоя диска.
#[test]
fn b39_b41_b42_b62_b66_two_phase_safe_updates_ownership_pending_and_failed_persist() {
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeWarpApi::default();
    let mut tunnels = FakeTunnelDir::default();

    store
        .try_update(|d| {
            WarpService::register_account(
                d,
                &mut api,
                &tunnels,
                &RegisterRequest::default(),
                synth_secret(70),
            )
        })
        .expect("reg");

    // 1. B39/B40: двухфазное execute_create переживает сбой сохранения диска без дублирования туннеля.
    let create_req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: "HEL".to_owned(),
        mode: TargetMode::Kernel,
        target_id: String::new(),
        name: "WARP".to_owned(),
        address_v4: String::new(),
        protocol: "awg".to_owned(),
        awg: None,
        enable_autopilot: true,
        filters: None,
        reuse_account: false,
    };
    let created_plan = WarpService::execute_create(
        store.data(),
        &mut api,
        &mut tunnels,
        &create_req,
        CreateContext {
            active_scan_key: None,
            new_secret_bytes: synth_secret(71),
            salt: 77,
            now_unix: 1000,
        },
    )
    .expect("execute_create");
    let created_id = created_plan.apply_result().tunnel_id.clone();
    assert_eq!(tunnels.created_confs.len(), 1);
    assert!(!format!("{created_plan:?}").contains("tok-synth"));

    // Первая попытка сохранения на диск падает — память откатывается, туннель НЕ создаётся заново.
    store.backend_mut().fail_next_save = Some("io err".to_owned());
    assert_eq!(
        store
            .update(|d| created_plan.commit_to_data(d, 77))
            .expect_err("500")
            .http_status(),
        500
    );
    assert!(!store.is_owned(&created_id));

    // Повторная чистая фиксация идемпотентно сохраняет владение и tunnel_accounts.
    let res = store
        .update(|d| created_plan.commit_to_data(d, 77))
        .expect("commit retry ok");
    assert_eq!(res.tunnel_id, created_id);
    assert!(store.is_owned(&created_id));
    assert_eq!(store.data().tunnel_accounts.len(), 1);
    assert_eq!(tunnels.created_confs.len(), 1);

    // 2. save_config отклоняет включённый профиль на чужой туннель даже при tunnels=None (B51).
    let mut bad_cfg = store.data().config.clone();
    bad_cfg.profile_mode = ProfileMode::Multi;
    bad_cfg.profiles.push(Profile {
        id: "p-foreign".to_owned(),
        name: "Foreign".to_owned(),
        enabled: true,
        target_mode: TargetMode::Kernel,
        target_id: "foreign-id".to_owned(),
        filters: Default::default(),
        provider: ProviderKind::Warp,
    });
    assert_eq!(
        store
            .try_update(|d| WarpService::save_config(d, None, bad_cfg, 88))
            .expect_err("foreign profile")
            .http_status(),
        403
    );

    // 3. apply_swap отклоняет пустой target_id (400).
    let empty_id_err = WarpService::prepare_swap(
        store.data(),
        &tunnels,
        &ApplyRequest {
            action: "swap".to_owned(),
            endpoint: "162.159.193.1:2408".to_owned(),
            colo: "FRA".to_owned(),
            mode: TargetMode::Kernel,
            target_id: "   ".to_owned(),
            name: String::new(),
            address_v4: String::new(),
            protocol: "awg".to_owned(),
            awg: None,
            enable_autopilot: false,
            filters: None,
            reuse_account: false,
        },
        1,
        1100,
    )
    .expect_err("empty target_id");
    assert_eq!(empty_id_err.http_status(), 400);

    // 4. Двухфазный PreparedWarpSwap: запись pending → блокировка повторного swap (409)
    // → Ambiguous при TunnelsUnavailable → восстановление перечитыванием без слепого повтора.
    let swap_req = ApplyRequest {
        action: "swap".to_owned(),
        endpoint: "162.159.193.2:2408".to_owned(),
        colo: "FRA".to_owned(),
        mode: TargetMode::Kernel,
        target_id: created_id.clone(),
        name: String::new(),
        address_v4: String::new(),
        protocol: "awg".to_owned(),
        awg: None,
        enable_autopilot: false,
        filters: None,
        reuse_account: false,
    };
    let prepared = WarpService::prepare_swap(store.data(), &tunnels, &swap_req, 2, 1200)
        .expect("prepare swap");
    store
        .try_update(|d| prepared.record_pending(d))
        .expect("record pending");
    assert!(store.data().has_pending_op(TargetMode::Kernel, &created_id));

    // Проверяем сериализацию pendingOps (B66: без секретов, строгий кодек).
    let (_, encoded) = encode_module_data(store.data()).expect("encode");
    let encoded_str = String::from_utf8(encoded.clone()).expect("utf8");
    assert!(encoded_str.contains("\"pendingOps\""));
    let decoded = decode_module_data(&encoded).expect("decode");
    assert_eq!(decoded.pending_ops.len(), 1);
    assert_eq!(decoded.pending_ops[0].kind, PendingOpKind::WarpSwap);

    // Вторая попытка swap на тот же туннель отклоняется с 409 freevpn.conflict.
    let conflict = WarpService::prepare_swap(store.data(), &tunnels, &swap_req, 3, 1205)
        .expect_err("pending conflict");
    assert_eq!(conflict.http_status(), 409);
    assert_eq!(conflict.code(), "freevpn.conflict");

    // Сбой связи с ядром → SwapExecError::Ambiguous (pending сохраняется).
    tunnels.swap_error = Some("ndms_timeout".to_owned());
    let exec_err = prepared
        .execute(store.data(), &mut tunnels, true)
        .expect_err("ambiguous");
    assert!(exec_err.is_ambiguous());
    assert_eq!(exec_err.error().http_status(), 502);
    tunnels.swap_error = None;

    // Восстановление: эндпоинт на роутере не изменился → NotApplied, pending очищается.
    let plan = recover_pending_ops(store.data(), &tunnels);
    assert_eq!(plan.entries.len(), 1);
    assert_eq!(plan.entries[0].outcome, PendingOpOutcome::NotApplied);
    store
        .update(|d| plan.apply_to_data(d))
        .expect("clear pending");
    assert!(store.data().pending_ops.is_empty());

    // После очистки pendingOps отсутствует в JSON.
    let (_, clean_bytes) = encode_module_data(store.data()).expect("encode clean");
    assert!(!String::from_utf8(clean_bytes).unwrap().contains("pendingOps"));

    // 5. Дрейф эндпоинта между prepare_swap и execute → Definite(409 Conflict) + abort_pending.
    let prepared2 = WarpService::prepare_swap(store.data(), &tunnels, &swap_req, 4, 1300)
        .expect("prepare 2");
    store
        .try_update(|d| prepared2.record_pending(d))
        .expect("record pending 2");
    tunnels.tunnels.get_mut(&created_id).unwrap().endpoint = "162.159.195.9:2408".to_owned();
    let drift_err = prepared2
        .execute(store.data(), &mut tunnels, true)
        .expect_err("drift");
    assert!(matches!(drift_err, SwapExecError::Definite(_)));
    assert_eq!(drift_err.into_error().http_status(), 409);
    store
        .update(|d| prepared2.abort_pending(d))
        .expect("abort pending");
    assert!(store.data().pending_ops.is_empty());

    // 6. Удаление туннеля пользователем: reconcile_owned очищает и pending_ops (B62).
    store
        .update(|d| {
            d.upsert_pending_op(PendingTunnelOp {
                kind: PendingOpKind::WarpSwap,
                target_mode: TargetMode::Kernel,
                target_id: created_id.clone(),
                profile_id: String::new(),
                old_endpoint: "162.159.195.9:2408".to_owned(),
                target_endpoint: "162.159.193.2:2408".to_owned(),
                target_peer_public_key: String::new(),
                target_name: String::new(),
                started_at_unix: 1400,
                tunnel_applied: false,
            });
        })
        .expect("seed pending");
    store.reconcile_owned(&BTreeSet::new()).expect("reconcile empty");
    assert!(store.data().owned.is_empty());
    assert!(store.data().pending_ops.is_empty());
}

// Регрессии Review 3 (WARP):
// - конкурентный record_pending не перезаписывает чужую pending-операцию (409) и abort_pending не снимает чужую;
// - ExecutedWarpCreate::commit_to_data чистит только явно устаревшие туннели и сохраняет конкурентно созданные;
// - восстановление PendingOpKind::WarpCreate без tunnel_accounts явно сигнализирует CreateRecoveredWithoutAccount.
#[test]
fn review3_warp_concurrent_pending_stale_prune_and_create_recovery() {
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeWarpApi::default();
    let mut tunnels = FakeTunnelDir::default();

    store
        .try_update(|d| {
            WarpService::register_account(
                d,
                &mut api,
                &tunnels,
                &RegisterRequest::default(),
                synth_secret(91),
            )
        })
        .expect("reg");

    // Создаём исходный живой туннель t-alive и добавляем в store устаревший t-dead и t-dead-pending.
    let base_req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: "HEL".to_owned(),
        mode: TargetMode::Kernel,
        target_id: String::new(),
        name: "WARP".to_owned(),
        address_v4: String::new(),
        protocol: "awg".to_owned(),
        awg: None,
        enable_autopilot: false,
        filters: None,
        reuse_account: false,
    };
    let plan_alive = WarpService::execute_create(
        store.data(),
        &mut api,
        &mut tunnels,
        &base_req,
        CreateContext {
            active_scan_key: None,
            new_secret_bytes: synth_secret(92),
            salt: 11,
            now_unix: 1000,
        },
    )
    .expect("create alive");
    let alive_id = store
        .update(|d| plan_alive.commit_to_data(d, 11))
        .expect("commit alive")
        .tunnel_id;

    let dead_acct = store.data().account.clone().unwrap();
    store
        .update(|d| {
            d.mark_owned("t-dead".to_owned());
            d.mark_owned("t-dead-pending".to_owned());
            d.tunnel_accounts.push(TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-dead".to_owned(),
                account: dead_acct.clone(),
            });
            d.tunnel_accounts.push(TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-dead-pending".to_owned(),
                account: dead_acct.clone(),
            });
        })
        .expect("seed stale");

    // 1. Два конкурентных prepare_swap на одном снимке: второй record_pending получает 409,
    // не перезаписывает первый pending_op, и его abort_pending возвращает false без снятия первого.
    let swap_a = ApplyRequest {
        action: "swap".to_owned(),
        endpoint: "162.159.193.10:2408".to_owned(),
        colo: "FRA".to_owned(),
        mode: TargetMode::Kernel,
        target_id: alive_id.clone(),
        name: String::new(),
        address_v4: String::new(),
        protocol: "awg".to_owned(),
        awg: None,
        enable_autopilot: false,
        filters: None,
        reuse_account: false,
    };
    let swap_b = ApplyRequest {
        endpoint: "162.159.193.20:2408".to_owned(),
        colo: "AMS".to_owned(),
        ..swap_a.clone()
    };
    let prep_a = WarpService::prepare_swap(store.data(), &tunnels, &swap_a, 1, 1100).expect("prep A");
    let prep_b = WarpService::prepare_swap(store.data(), &tunnels, &swap_b, 2, 1101).expect("prep B");

    store
        .try_update(|d| prep_a.record_pending(d))
        .expect("record A");
    let err_b = store
        .try_update(|d| prep_b.record_pending(d))
        .expect_err("second record must conflict");
    assert_eq!(err_b.http_status(), 409);
    assert_eq!(err_b.code(), "freevpn.conflict");
    // Первый pending не перезаписан.
    assert_eq!(
        store
            .data()
            .pending_op_for(TargetMode::Kernel, &alive_id)
            .expect("A still pending")
            .target_endpoint,
        "162.159.193.10:2408"
    );
    // abort_pending от B не снимает чужую операцию A.
    let aborted_b = store.update(|d| prep_b.abort_pending(d)).expect("abort B");
    assert!(!aborted_b);
    assert!(store.data().has_pending_op(TargetMode::Kernel, &alive_id));
    // abort_pending от A снимает собственную операцию.
    let aborted_a = store.update(|d| prep_a.abort_pending(d)).expect("abort A");
    assert!(aborted_a);
    assert!(store.data().pending_ops.is_empty());

    // 2. Конкурентный execute_create: снимок plan_a видит только alive_id (t-dead и t-dead-pending отсутствуют).
    let plan_a = WarpService::execute_create(
        store.data(),
        &mut api,
        &mut tunnels,
        &base_req,
        CreateContext {
            active_scan_key: None,
            new_secret_bytes: synth_secret(93),
            salt: 12,
            now_unix: 1200,
        },
    )
    .expect("create A");
    let id_a = plan_a.apply_result().tunnel_id.clone();

    // До commit_to_data(plan_a) в хранилище уже успел зафиксироваться конкурентный туннель
    // t-concurrent и появилась активная pending-операция для t-dead-pending.
    store
        .update(|d| {
            d.mark_owned("t-concurrent".to_owned());
            d.tunnel_accounts.push(TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-concurrent".to_owned(),
                account: dead_acct.clone(),
            });
            d.upsert_pending_op(PendingTunnelOp {
                kind: PendingOpKind::WarpSwap,
                target_mode: TargetMode::Kernel,
                target_id: "t-dead-pending".to_owned(),
                profile_id: String::new(),
                old_endpoint: "162.159.192.1:2408".to_owned(),
                target_endpoint: "162.159.193.30:2408".to_owned(),
                target_peer_public_key: String::new(),
                target_name: String::new(),
                started_at_unix: 1201,
                tunnel_applied: false,
            });
        })
        .expect("concurrent commit");

    store
        .update(|d| plan_a.commit_to_data(d, 12))
        .expect("commit A");

    // t-dead вычищен, а alive_id, id_a, конкурентный t-concurrent и t-dead-pending сохранены!
    assert!(!store.is_owned("t-dead"));
    assert!(!store
        .data()
        .tunnel_accounts
        .iter()
        .any(|ta| ta.tunnel_id == "t-dead"));
    assert!(store.is_owned(&alive_id));
    assert!(store.is_owned(&id_a));
    assert!(store.is_owned("t-concurrent"));
    assert!(store
        .data()
        .tunnel_accounts
        .iter()
        .any(|ta| ta.tunnel_id == "t-concurrent"));
    assert!(store.is_owned("t-dead-pending"));
    assert!(store
        .data()
        .has_pending_op(TargetMode::Kernel, "t-dead-pending"));

    // 3. Восстановление PendingOpKind::WarpCreate без tunnel_accounts → CreateRecoveredWithoutAccount;
    // при наличии tunnel_accounts → AppliedOnRouter.
    store
        .update(|d| {
            d.pending_ops.clear();
        })
        .expect("clear pending");
    tunnels.insert_tunnel(TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-orphan".to_owned(),
        name: "WARP HEL".to_owned(),
        iface: "awg9".to_owned(),
        endpoint: "162.159.192.7:2408".to_owned(),
        address_v4: "172.16.0.9".to_owned(),
        local_public_key: "orphan-pub".to_owned(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    tunnels.insert_tunnel(TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-complete".to_owned(),
        name: "WARP FRA".to_owned(),
        iface: "awg10".to_owned(),
        endpoint: "162.159.192.8:2408".to_owned(),
        address_v4: "172.16.0.10".to_owned(),
        local_public_key: "complete-pub".to_owned(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    store
        .update(|d| {
            d.tunnel_accounts.push(TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-complete".to_owned(),
                account: dead_acct,
            });
            d.upsert_pending_op(PendingTunnelOp {
                kind: PendingOpKind::WarpCreate,
                target_mode: TargetMode::Kernel,
                target_id: "t-orphan".to_owned(),
                profile_id: String::new(),
                old_endpoint: String::new(),
                target_endpoint: "162.159.192.7:2408".to_owned(),
                target_peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
                target_name: "WARP HEL".to_owned(),
                started_at_unix: 1300,
                tunnel_applied: true,
            });
            d.upsert_pending_op(PendingTunnelOp {
                kind: PendingOpKind::WarpCreate,
                target_mode: TargetMode::Kernel,
                target_id: "t-complete".to_owned(),
                profile_id: String::new(),
                old_endpoint: String::new(),
                target_endpoint: "162.159.192.8:2408".to_owned(),
                target_peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
                target_name: "WARP FRA".to_owned(),
                started_at_unix: 1301,
                tunnel_applied: true,
            });
        })
        .expect("seed create pending");

    let rec = recover_pending_ops(store.data(), &tunnels);
    assert_eq!(rec.entries.len(), 2);
    assert_eq!(
        rec.entries
            .iter()
            .find(|e| e.op.target_id == "t-orphan")
            .unwrap()
            .outcome,
        PendingOpOutcome::CreateRecoveredWithoutAccount {
            endpoint: "162.159.192.7:2408".to_owned()
        }
    );
    assert_eq!(
        rec.entries
            .iter()
            .find(|e| e.op.target_id == "t-complete")
            .unwrap()
            .outcome,
        PendingOpOutcome::AppliedOnRouter {
            endpoint: "162.159.192.8:2408".to_owned()
        }
    );
    store
        .update(|d| rec.apply_to_data(d))
        .expect("apply recovery");
    assert!(store.is_owned("t-orphan"));
    assert!(store.is_owned("t-complete"));
    assert!(store.data().pending_ops.is_empty());
}

// B1, B2, B11, B12: двухшаговый POST /reg + PATCH /reg/{id}, фильтрация враждебных полей ответа,
// однократный немедленный повтор GET /account без повтора PUT и отклонение управляющих байтов в лицензии.
#[test]
fn b1_b2_b11_b12_two_step_reg_patch_and_license_single_retry_recovery() {
    let (priv_k, pub_k) = keypair_from_secret_bytes(synth_secret(101));

    // 1. Двухшаговый ответ POST /reg (warp_enabled=false) + PATCH с новым config.peers:
    // id и token берутся из POST, конфигурация — из PATCH.
    let reg_body = format!(
        r#"{{"id":"dev-2step","token":"tok-2step","warp_enabled":false,"account":{{"account_type":"free","warp_plus":true,"quota":0}},"config":{{"client_id":"AQID","peers":[{{"public_key":"{WARP_PEER_PUBLIC_KEY}"}}],"interface":{{"addresses":{{"v4":"172.16.0.2"}}}}}}}}"#
    );
    let patch_body = format!(
        r#"{{"warp_enabled":true,"account":{{"account_type":"free","warp_plus":true,"quota":0}},"config":{{"client_id":"BAUG","peers":[{{"public_key":"{WARP_PEER_PUBLIC_KEY}"}}],"interface":{{"addresses":{{"v4":"172.16.0.7","v6":"2606:4700:110::7"}}}}}}}}"#
    );
    let (merged, needs_patch) = parse_registration_response_with_patch(
        reg_body.as_bytes(),
        Some(patch_body.as_bytes()),
        &priv_k,
        &pub_k,
        1_700_000_000,
    )
    .expect("merge patch");
    assert!(needs_patch);
    assert_eq!(merged.id, "dev-2step");
    assert_eq!(merged.token, "tok-2step");
    assert_eq!(merged.client_id, "BAUG");
    assert_eq!(merged.address_v4, "172.16.0.7");
    assert_eq!(merged.address_v6, "2606:4700:110::7");
    assert!(!merged.warp_plus);

    // 2. Враждебные ответы релея (loopback IPv4, управляющие байты в token/account_type/license) отклоняются.
    for bad in [
        format!(r#"{{"id":"dev-1","token":"tok\r\nX-Injected: 1","config":{{"peers":[{{"public_key":"{WARP_PEER_PUBLIC_KEY}"}}]}}}}"#),
        format!(r#"{{"id":"dev-1","token":"tok","account":{{"account_type":"free\nEvil"}},"config":{{"peers":[{{"public_key":"{WARP_PEER_PUBLIC_KEY}"}}]}}}}"#),
        format!(r#"{{"id":"dev-1","token":"tok","account":{{"account_type":"unlimited","quota":100,"license":"lic\nEvil"}},"config":{{"peers":[{{"public_key":"{WARP_PEER_PUBLIC_KEY}"}}]}}}}"#),
        format!(r#"{{"id":"dev-1","token":"tok","config":{{"peers":[{{"public_key":"{WARP_PEER_PUBLIC_KEY}"}}],"interface":{{"addresses":{{"v4":"127.0.0.1"}}}}}}}}"#),
    ] {
        assert!(
            parse_registration_response(bad.as_bytes(), &priv_k, &pub_k, 100).is_err(),
            "враждебный ответ принят: {bad}"
        );
    }

    // 3. B11: PUT успешен, первый GET падает с 503 → ровно 1 немедленный повтор GET без повтора PUT.
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeWarpApi::default();
    let tunnels = FakeTunnelDir::default();
    store
        .try_update(|d| {
            WarpService::register_account(
                d,
                &mut api,
                &tunnels,
                &RegisterRequest::default(),
                synth_secret(102),
            )
        })
        .expect("reg");

    // Управляющие байты в ключе лицензии отклоняются с 400 до вызова API.
    let bad_lic = store
        .try_update(|d| WarpService::set_license(d, &mut api, "KEY\r\nINJECT"))
        .expect_err("control chars in license");
    assert_eq!(bad_lic.http_status(), 400);
    assert_eq!(api.put_license_calls, 0);

    api.fail_first_get_meta = Some(CloudflareApiError::from_response(503, b"reset", false));
    let confirmed = store
        .try_update(|d| WarpService::set_license(d, &mut api, "PAID-RETRY-OK"))
        .expect("license confirmed on immediate retry");
    assert_eq!(api.put_license_calls, 1);
    assert_eq!(api.get_meta_calls, 2);
    assert!(confirmed.warp_plus);
    assert!(!confirmed.license_unverified);

    // 4. Если первый GET отвечает 400 (неповторяемый), второго GET нет и выставляется license_unverified.
    api.put_license_calls = 0;
    api.get_meta_calls = 0;
    api.fail_first_get_meta = Some(CloudflareApiError::from_response(400, b"bad req", false));
    let unverified = store
        .try_update(|d| WarpService::set_license(d, &mut api, "PAID-NO-RETRY"))
        .expect("license saved unverified");
    assert_eq!(api.put_license_calls, 1);
    assert_eq!(api.get_meta_calls, 1);
    assert!(!unverified.warp_plus);
    assert!(unverified.license_unverified);
}

// B5, B6, B8, B9, B18, B19: импорт — несоответствие пары ключей, лимит 64 КБ, дубликат без записи,
// замена занятого слота свободным ключом без удаления живой регистрации, откат при сбое записи.
#[test]
fn b5_b6_b8_b9_b18_b19_import_replacement_duplicate_and_rollback() {
    let (priv1, pub1) = keypair_from_secret_bytes(synth_secret(110));
    let (priv2, pub2) = keypair_from_secret_bytes(synth_secret(111));
    let (priv3, _pub3) = keypair_from_secret_bytes(synth_secret(112));

    // B9: превышение 64 КБ, несоответствующая пара PrivateKey/PublicKey, управляющие байты в account_type,
    // некорректные CIDR префиксы.
    let oversized = "a".repeat(MAX_IMPORT_BYTES + 1);
    assert_eq!(parse_account_import(&oversized, 1).unwrap_err().http_status(), 400);

    let mismatched_pair = format!(r#"{{"private_key":"{priv1}","public_key":"{pub2}"}}"#);
    assert_eq!(
        parse_account_import(&mismatched_pair, 1)
            .unwrap_err()
            .http_status(),
        400
    );

    let matching_pair = format!(r#"{{"private_key":"{priv1}","public_key":"{pub1}"}}"#);
    assert_eq!(parse_account_import(&matching_pair, 1).unwrap().public_key, pub1);

    for hostile in [
        format!(r#"{{"private_key":"{priv1}","account_type":"free\nEvil"}}"#),
        format!(r#"{{"private_key":"{priv1}","token":"tok\r\nBad","id":"dev-1"}}"#),
        format!(r#"{{"private_key":"{priv1}","license":"lic\0bad"}}"#),
        format!(r#"{{"private_key":"{priv1}","address_v4":"172.16.0.5/+32"}}"#),
        format!(r#"{{"private_key":"{priv1}","address_v4":"172.16.0.5/08"}}"#),
        format!(r#"{{"private_key":"{priv1}","address_v4":"172.16.0.5/032"}}"#),
        format!(r#"{{"private_key":"{priv1}","address_v6":"2606:4700::1/+64"}}"#),
        format!(r#"{{"private_key":"{priv1}","address_v6":"2606:4700::1/08"}}"#),
        format!("device_id = 'dev-1' # comment\nprivate_key = '{priv1}'\n"),
    ] {
        assert_eq!(
            parse_account_import(&hostile, 1)
                .expect_err("должен отклонить враждебный импорт")
                .http_status(),
            400
        );
    }

    // JSON account с `quota: null` не отбрасывает остальные поля account.
    let json_null_quota = format!(
        r#"{{"id":"dev-null","token":"tok-null","private_key":"{priv1}","account":{{"account_type":"unlimited","warp_plus":true,"license":"LIC-NULL-1","quota":null,"premium_data":null}}}}"#
    );
    let parsed_null_quota = parse_account_import(&json_null_quota, 1).expect("null quota import");
    assert_eq!(parsed_null_quota.account_type, "unlimited");
    assert!(parsed_null_quota.warp_plus);
    assert_eq!(parsed_null_quota.license, "LIC-NULL-1");

    // Неполная квадратная скобка в Reserved не ломает разбор.
    let conf_half_bracket = format!(
        "[Interface]\nPrivateKey = {priv1}\n# Reserved = [10, 20, 30\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n"
    );
    assert_eq!(
        parse_account_import(&conf_half_bracket, 1)
            .expect("reserved half bracket")
            .reserved(),
        [10, 20, 30]
    );

    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeWarpApi::default();
    let mut tunnels = FakeTunnelDir::default();

    // 1. Импорт аккаунта с токеном на пустой слот: происхождение fail-closed -> Unknown (G1).
    let json1 = format!(
        r#"{{"id":"unused-1","token":"tok-1","private_key":"{priv1}","peer_public_key":"{WARP_PEER_PUBLIC_KEY}","address_v4":"172.16.0.5"}}"#
    );
    let out1 = store
        .try_update(|d| WarpService::import_account(d, &tunnels, &json1, 100))
        .expect("import 1");
    assert!(out1.retired_account.is_none());
    assert_eq!(out1.account.token_origin, awgm_mod_freevpn::warp::PublicTokenOrigin::Unknown);
    assert_eq!(store.data().account.as_ref().unwrap().token_origin, TokenOrigin::Unknown);
    // Привязка лицензии для импортированного аккаунта с токеном fail-closed (409 conflict, без сети).
    let lic_err = store
        .try_update(|d| WarpService::set_license(d, &mut api, "IMPORTED-KEY"))
        .expect_err("imported token origin must fail closed on license");
    assert_eq!(lic_err.code(), "freevpn.conflict");
    assert_eq!(lic_err.http_status(), 409);
    let writes_after_first = store.backend().writes;

    // 2. Повторный идентичный импорт (даже с новым now_unix): идемпотентен, без лишней записи на диск
    // и без вывода собственной регистрации (MODULES.md §5).
    let out_dup = store
        .try_update(|d| WarpService::import_account(d, &tunnels, &json1, 500))
        .expect("duplicate import");
    assert!(out_dup.retired_account.is_none());
    assert_eq!(out_dup.account.created_at_unix, 100);
    assert_eq!(store.backend().writes, writes_after_first);

    // 3. Откат транзакции при сбое записи на диск: прежний слот не меняется, старый аккаунт не снимается.
    let json2 = format!(
        r#"{{"id":"unused-2","token":"tok-2","private_key":"{priv2}","peer_public_key":"{WARP_PEER_PUBLIC_KEY}","address_v4":"172.16.0.6"}}"#
    );
    store.backend_mut().fail_next_save = Some("ENOSPC".to_owned());
    let save_err = store
        .try_update(|d| WarpService::import_account(d, &tunnels, &json2, 200))
        .expect_err("storage error must rollback");
    assert_eq!(save_err.code(), "freevpn.storage_error");
    assert_eq!(store.data().account.as_ref().unwrap().id, "unused-1");
    assert!(api.deleted_ids.is_empty());

    // 4a. Замена импортированного слота (TokenOrigin::Unknown) НЕ шлёт токен на официальный Cloudflare (G1).
    let out2_imp = store
        .try_update(|d| WarpService::import_account(d, &tunnels, &json2, 201))
        .expect("replace unused imported");
    assert!(out2_imp.retired_account.is_none());
    assert!(api.deleted_ids.is_empty());

    // 4b. Замена официально зарегистрированного неиспользуемого слота новым импортом
    // возвращает прежний в retired_account (B8).
    store
        .update(|d| {
            let acct = d.account.as_mut().unwrap();
            acct.id = "official-unused-1".to_owned();
            acct.token_origin = TokenOrigin::Official;
        })
        .expect("mark official");
    let out2 = store
        .try_update(|d| WarpService::import_account(d, &tunnels, &json1, 202))
        .expect("replace unused official");
    assert_eq!(out2.retired_account.as_ref().unwrap().id, "official-unused-1");
    WarpService::retire_account(&mut api, out2.retired_account.as_ref());
    assert_eq!(api.deleted_ids, vec!["official-unused-1".to_owned()]);
    api.deleted_ids.clear();

    // Возвращаем json2 в основной слот для шага 5.
    let _ = store
        .try_update(|d| WarpService::import_account(d, &tunnels, &json2, 203))
        .expect("restore json2");

    // 5. Ключ текущего слота (pub2) занят живым туннелем:
    // - повторный импорт этого же занятого ключа отклоняется (409 freevpn.key_in_use);
    // - импорт ДРУГОГО свободного ключа (priv3) РАЗРЕШАЕТСЯ, чтобы разблокировать скан,
    //   и НЕ выводит живую регистрацию unused-2 в retired_account (Go TestAccountKeyInUse).
    tunnels.insert_tunnel(TunnelRef {
        mode: TargetMode::Native,
        id: "live-warp-1".to_owned(),
        name: "WARP Live".to_owned(),
        iface: "nwg1".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        address_v4: "172.16.0.6".to_owned(),
        local_public_key: pub2.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    assert_eq!(
        WarpService::account_key_in_use_by(store.data(), &tunnels)
            .expect("key check")
            .as_deref(),
        Some("WARP Live")
    );

    let same_live_err = store
        .try_update(|d| WarpService::import_account(d, &tunnels, &json2, 300))
        .expect_err("importing live key must fail");
    assert_eq!(same_live_err.code(), "freevpn.key_in_use");
    assert_eq!(same_live_err.http_status(), 409);

    let conf3 = format!(
        "[Interface]\nPrivateKey = {priv3}\nAddress = 172.16.0.9/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n"
    );
    let spare_out = store
        .try_update(|d| WarpService::import_account(d, &tunnels, &conf3, 301))
        .expect("spare key import succeeds when old slot is in use");
    assert!(spare_out.retired_account.is_none());
    assert_ne!(spare_out.account.public_key, pub2);
    assert_eq!(
        WarpService::account_key_in_use_by(store.data(), &tunnels).expect("free after spare"),
        None
    );

    // 6. B19: fail-closed при сбое list_keys для import/account_key_in_use_by,
    // но первичная регистрация на пустом слоте остаётся доступной.
    tunnels.list_error = Some("rci down".to_owned());
    assert_eq!(
        WarpService::account_key_in_use_by(store.data(), &tunnels)
            .unwrap_err()
            .http_status(),
        502
    );
    assert_eq!(
        store
            .try_update(|d| WarpService::import_account(d, &tunnels, &conf3, 302))
            .unwrap_err()
            .http_status(),
        502
    );
    store
        .update(|d| {
            d.account = None;
        })
        .expect("clear primary");
    let fresh = store
        .try_update(|d| {
            WarpService::register_account(
                d,
                &mut api,
                &tunnels,
                &RegisterRequest::default(),
                synth_secret(113),
            )
        })
        .expect("initial registration works when tunnel inventory fails");
    assert!(!fresh.account.id.is_empty());
    tunnels.list_error = None;

    // 7. B5/B6: custom relay при активной платной лицензии отказывает ДО вызова register_new
    // и полностью сохраняет прежний аккаунт.
    store
        .try_update(|d| WarpService::set_license(d, &mut api, "PAID-KEEP-SAFE"))
        .expect("set paid license");
    let reg_before = api.register_calls;
    let relay_req = RegisterRequest {
        force: true,
        relay_url: "https://relay.example.com".to_owned(),
        proxy_url: String::new(),
    };
    let relay_err = store
        .try_update(|d| {
            WarpService::register_account(d, &mut api, &tunnels, &relay_req, synth_secret(114))
        })
        .expect_err("custom relay must not drop WARP+ license");
    assert_eq!(relay_err.code(), "freevpn.conflict");
    assert_eq!(api.register_calls, reg_before);
    assert_eq!(store.data().account.as_ref().unwrap().license, "PAID-KEEP-SAFE");
}

// B16, B20, B45, B51, B66: валидация/нормализация экспорта, выбор аккаунта для owned-туннеля,
// защита ротированного основного слота от удаления при очистке устаревших tunnel_accounts
// и выбор аккаунта сканера с учётом внешнего WARP-маршрута.
#[test]
fn b16_b20_b45_b51_b66_export_validation_account_selection_and_stale_safety() {
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeWarpApi::default();
    let mut tunnels = FakeTunnelDir::default();

    store
        .try_update(|d| {
            WarpService::register_account(
                d,
                &mut api,
                &tunnels,
                &RegisterRequest::default(),
                synth_secret(120),
            )
        })
        .expect("reg");

    // Создаём собственный туннель с отдельным аккаунтом WARP.
    let created = store
        .try_update(|d| {
            WarpService::apply(
                d,
                &mut api,
                &mut tunnels,
                &ApplyRequest {
                    action: "create".to_owned(),
                    endpoint: "162.159.192.1:2408".to_owned(),
                    colo: "HEL".to_owned(),
                    mode: TargetMode::Kernel,
                    target_id: String::new(),
                    name: "WARP".to_owned(),
                    address_v4: String::new(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                    reuse_account: false,
                },
                None,
                synth_secret(121),
                1,
            )
        })
        .expect("create warp");
    let tun_priv = store.data().tunnel_accounts[0].account.private_key.clone();
    let primary_priv = store.data().account.as_ref().unwrap().private_key.clone();
    assert_ne!(tun_priv, primary_priv);

    // 1. B45: export_tunnel_conf выбирает индивидуальный ключ owned-туннеля, чужой отклоняет (403).
    let tun_export = WarpService::export_tunnel_conf(
        store.data(),
        TargetMode::Kernel,
        &created.tunnel_id,
        &ExportRequest {
            endpoint: "162.159.192.1:2408".to_owned(),
            colo: "HEL".to_owned(),
            protocol: "awg".to_owned(),
            mtu: 1280,
            awg: None,
        },
        1,
    )
    .expect("export owned tunnel");
    assert!(tun_export.content.contains(&format!("PrivateKey = {tun_priv}")));
    assert!(!tun_export.content.contains(&primary_priv));
    assert!(!format!("{tun_export:?}").contains(&tun_priv));

    let foreign_export = WarpService::export_tunnel_conf(
        store.data(),
        TargetMode::Kernel,
        "foreign-id",
        &ExportRequest {
            endpoint: "162.159.192.1:2408".to_owned(),
            colo: String::new(),
            protocol: "awg".to_owned(),
            mtu: 1280,
            awg: None,
        },
        1,
    )
    .expect_err("foreign tunnel export");
    assert_eq!(foreign_export.code(), "freevpn.not_owned");
    assert_eq!(foreign_export.http_status(), 403);

    // 2. Валидация экспорта: управляющие байты в endpoint, плохой MTU, валидный req.awg поверх битого stored awg.
    assert_eq!(
        WarpService::export_conf(
            store.data(),
            &ExportRequest {
                endpoint: "162.159.192.1:2408\n".to_owned(),
                colo: String::new(),
                protocol: "awg".to_owned(),
                mtu: 1280,
                awg: None,
            },
            1,
        )
        .unwrap_err()
        .http_status(),
        400
    );
    assert_eq!(
        WarpService::export_conf(
            store.data(),
            &ExportRequest {
                endpoint: "162.159.192.1:2408".to_owned(),
                colo: String::new(),
                protocol: "awg".to_owned(),
                mtu: 500,
                awg: None,
            },
            1,
        )
        .unwrap_err()
        .http_status(),
        400
    );

    let mut bad_stored_data = store.data().clone();
    bad_stored_data.config.awg.signature_profile = "custom".to_owned();
    bad_stored_data.config.awg.i1 = "<bad 1>".to_owned();
    assert_eq!(
        WarpService::export_conf(
            &bad_stored_data,
            &ExportRequest {
                endpoint: "162.159.192.1:2408".to_owned(),
                colo: String::new(),
                protocol: "awg".to_owned(),
                mtu: 1280,
                awg: None,
            },
            1,
        )
        .unwrap_err()
        .http_status(),
        400
    );
    // Явный валидный override_awg работает независимо от битого stored awg.
    let with_override = WarpService::export_conf(
        &bad_stored_data,
        &ExportRequest {
            endpoint: "162.159.192.1:2408".to_owned(),
            colo: "AMS".to_owned(),
            protocol: "awg".to_owned(),
            mtu: 1280,
            awg: Some(AwgParams {
                signature_profile: "custom".to_owned(),
                i1: "<b 0xdeadbeef>".to_owned(),
                ..AwgParams::default()
            }),
        },
        1,
    )
    .expect("valid override bypasses broken stored awg");
    assert_eq!(with_override.filename, "warp-ams-awg.conf");
    assert!(with_override.content.contains("I1 = <b 0xdeadbeef>\n"));

    // Повреждённый private_key в хранилище отклоняется до сборки `.conf`.
    let mut corrupt_acct_data = store.data().clone();
    corrupt_acct_data.account.as_mut().unwrap().private_key = "not-base64\nPostUp = evil".to_owned();
    assert_eq!(
        WarpService::export_conf(
            &corrupt_acct_data,
            &ExportRequest {
                endpoint: "162.159.192.1:2408".to_owned(),
                colo: String::new(),
                protocol: "wg".to_owned(),
                mtu: 1280,
                awg: None,
            },
            1,
        )
        .unwrap_err()
        .http_status(),
        400
    );

    // 3. B16: устаревший TunnelAccount с тем же ID, что и ротированный основной слот,
    // НЕ попадает в retired_accounts (защита активной регистрации primary у Cloudflare).
    let primary_snapshot = store.data().account.clone().unwrap();
    let mut rotated_primary = primary_snapshot.clone();
    let (rot_priv, rot_pub) = keypair_from_secret_bytes(synth_secret(122));
    rotated_primary.private_key = rot_priv;
    rotated_primary.public_key = rot_pub;
    store
        .update(|d| {
            d.account = Some(rotated_primary);
            d.mark_owned("t-dead-same-id".to_owned());
            d.tunnel_accounts.push(TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-dead-same-id".to_owned(),
                account: primary_snapshot.clone(),
            });
        })
        .expect("seed rotated id");
    let exec_plan = WarpService::execute_create(
        store.data(),
        &mut api,
        &mut tunnels,
        &ApplyRequest {
            action: "create".to_owned(),
            endpoint: "162.159.192.2:2408".to_owned(),
            colo: String::new(),
            mode: TargetMode::Kernel,
            target_id: String::new(),
            name: "WARP 2".to_owned(),
            address_v4: String::new(),
            protocol: "awg".to_owned(),
            awg: None,
            enable_autopilot: false,
            filters: None,
            reuse_account: false,
        },
        CreateContext {
            active_scan_key: None,
            new_secret_bytes: synth_secret(123),
            salt: 2,
            now_unix: 200,
        },
    )
    .expect("execute create");
    assert!(
        exec_plan
            .retired_accounts()
            .iter()
            .all(|a| a.id != primary_snapshot.id),
        "основной аккаунт с тем же id не должен попадать в retired_accounts"
    );

    // 4. B20/B51: select_scan_account_for_route — свободный ключ, откат к 1 незащищённому туннелю,
    // запрет сканирования через WARP с его же ключом, выключенный или без ключа внешний WARP.
    let acct = store.data().account.as_ref().unwrap().clone();
    let free_choice = select_scan_account_for_route(Some(&acct), &[], &tunnels, None).expect("free");
    assert_eq!(free_choice.interrupting_tunnel, None);

    let mut single_owner_dir = FakeTunnelDir::default();
    single_owner_dir.insert_tunnel(TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-single".to_owned(),
        name: "WARP Single".to_owned(),
        iface: "awg1".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: acct.public_key.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    let fallback_choice =
        select_scan_account_for_route(Some(&acct), &[], &single_owner_dir, None)
            .expect("single unprotected tunnel fallback");
    assert_eq!(
        fallback_choice.interrupting_tunnel.as_deref(),
        Some("WARP Single")
    );

    let outer_self = TunnelRef {
        mode: TargetMode::Native,
        id: "outer-self".to_owned(),
        name: "Outer WARP".to_owned(),
        iface: "nwg9".to_owned(),
        endpoint: "162.159.192.9:2408".to_owned(),
        address_v4: "172.16.0.9".to_owned(),
        local_public_key: acct.public_key.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    };
    assert_eq!(
        select_scan_account_for_route(Some(&acct), &[], &tunnels, Some(&outer_self))
            .unwrap_err()
            .code(),
        "freevpn.key_in_use"
    );
    let mut outer_unknown = outer_self.clone();
    outer_unknown.local_public_key.clear();
    assert_eq!(
        select_scan_account_for_route(Some(&acct), &[], &tunnels, Some(&outer_unknown))
            .unwrap_err()
            .code(),
        "freevpn.key_in_use"
    );
    let mut outer_stopped = outer_self;
    outer_stopped.local_public_key = "distinct-outer-pub".to_owned();
    outer_stopped.running = false;
    assert_eq!(
        select_scan_account_for_route(Some(&acct), &[], &tunnels, Some(&outer_stopped))
            .unwrap_err()
            .code(),
        "freevpn.conflict"
    );
}

// Межпровайдерная изоляция WARP ↔ ProtonVPN и транзакционный откат без повреждения соседнего провайдера.
#[test]
fn cross_provider_isolation_warp_proton_and_rollback() {
    let (warp_priv, warp_pub) = keypair_from_secret_bytes(synth_secret(130));
    let (proton_priv, proton_pub) = keypair_from_secret_bytes(synth_secret(131));
    let (_, peer_pub) = keypair_from_secret_bytes(synth_secret(132));

    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let tunnels = FakeTunnelDir::default();

    // 1. Заполняем только ProtonVPN; WARP export_conf обязан вернуть 409 NoAccount.
    store
        .update(|d| {
            d.proton = Some(ProtonAccount {
                source: ProtonSource::Custom,
                public_key: proton_pub.clone(),
                cert_expires_unix: 0,
                cert_refresh_unix: 0,
                servers: Vec::new(),
                servers_at_unix: 100,
                secrets: ProtonSecrets {
                    seed: String::new(),
                    private_key: proton_priv.clone(),
                    uid: String::new(),
                    access_token: String::new(),
                    refresh_token: String::new(),
                },
            });
            d.mark_owned("pv-owned-1".to_owned());
        })
        .expect("seed proton");

    assert_eq!(
        WarpService::export_conf(
            store.data(),
            &ExportRequest {
                endpoint: "162.159.192.1:2408".to_owned(),
                colo: String::new(),
                protocol: "awg".to_owned(),
                mtu: 1280,
                awg: None,
            },
            1,
        )
        .unwrap_err()
        .code(),
        "freevpn.no_account"
    );
    // Экспорт WARP для собственного туннеля Proton (есть в owned, но нет в WARP tunnel_accounts) → 409 NoAccount.
    assert_eq!(
        WarpService::export_tunnel_conf(
            store.data(),
            TargetMode::Kernel,
            "pv-owned-1",
            &ExportRequest {
                endpoint: "162.159.192.1:2408".to_owned(),
                colo: String::new(),
                protocol: "awg".to_owned(),
                mtu: 1280,
                awg: None,
            },
            1,
        )
        .unwrap_err()
        .code(),
        "freevpn.no_account"
    );

    // 2. Импорт WARP с ключом, уже принадлежащим ProtonVPN, отклоняется с 409 KeyInUse; слот Proton не тронут.
    let colliding_warp = format!(
        "[Interface]\nPrivateKey = {proton_priv}\nAddress = 172.16.0.2/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n"
    );
    let warp_coll_err = store
        .try_update(|d| WarpService::import_account(d, &tunnels, &colliding_warp, 101))
        .expect_err("warp must reject proton key collision");
    assert_eq!(warp_coll_err.code(), "freevpn.key_in_use");
    assert!(store.data().account.is_none());
    assert_eq!(store.data().proton.as_ref().unwrap().public_key, proton_pub);

    // 3. Импорт собственного независимого ключа WARP проходит и не затрагивает ProtonVPN.
    let warp_conf = format!(
        "[Interface]\nPrivateKey = {warp_priv}\nAddress = 172.16.0.2/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n"
    );
    store
        .try_update(|d| WarpService::import_account(d, &tunnels, &warp_conf, 102))
        .expect("warp import ok");
    assert_eq!(store.data().account.as_ref().unwrap().public_key, warp_pub);
    assert_eq!(store.data().proton.as_ref().unwrap().public_key, proton_pub);

    // 4. Симметрично: импорт Proton .conf с ключом WARP отклоняется с 409 KeyInUse; слот WARP не тронут.
    let colliding_proton = format!(
        "[Interface]\nPrivateKey = {warp_priv}\nAddress = 10.2.0.2/32\n[Peer]\n# NL-FREE#1\nPublicKey = {peer_pub}\nEndpoint = 198.51.100.10:51820\n"
    );
    let proton_coll_err = store
        .try_update(|d| {
            ProtonService::import(
                d,
                &tunnels,
                &ProtonImportRequest {
                    confs: vec![colliding_proton],
                },
                103,
            )
        })
        .expect_err("proton must reject warp key collision");
    assert_eq!(proton_coll_err.code(), "freevpn.key_in_use");
    assert_eq!(store.data().proton.as_ref().unwrap().public_key, proton_pub);
    assert_eq!(store.data().account.as_ref().unwrap().public_key, warp_pub);

    // 5. Откат при сбое диска на delete_account сохраняет и WARP, и Proton; успешное удаление WARP не трогает Proton.
    store.backend_mut().fail_next_save = Some("io fail".to_owned());
    assert_eq!(
        store
            .try_update(|d| WarpService::delete_account(d, &tunnels))
            .unwrap_err()
            .http_status(),
        500
    );
    assert_eq!(store.data().account.as_ref().unwrap().public_key, warp_pub);
    assert_eq!(store.data().proton.as_ref().unwrap().public_key, proton_pub);

    store
        .try_update(|d| WarpService::delete_account(d, &tunnels))
        .expect("delete warp");
    assert!(store.data().account.is_none());
    assert_eq!(store.data().proton.as_ref().unwrap().public_key, proton_pub);

    store
        .try_update(|d| ProtonService::delete(d, &tunnels))
        .expect("delete proton");
    assert!(store.data().proton.is_none());
}
