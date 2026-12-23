//! Кейсы P2 по ProtonVPN (`proton`): B53–B60, B66.

mod support;

use std::collections::BTreeMap;

use awgm_mod_freevpn::error::FreeVpnError;
use awgm_mod_freevpn::proton::{
    ProtonApiClient, ProtonApiError, ProtonApplyRequest, ProtonCertInfo, ProtonConnectRequest,
    ProtonGuestSession, ProtonImportRequest, ProtonLogicalEntry, ProtonLogicalServer,
    ProtonSecrets, ProtonService, derive_proton_keys, filter_free_servers, parse_proton_conf,
};
use awgm_mod_freevpn::store::{PendingOpKind, PendingTunnelOp};
use support::{MemoryDataBackend, TestStore};
use awgm_mod_freevpn::warp::{
    ObfuscationSource, PendingOpOutcome, SwapExecError, SwapOptions, TargetMode, TunnelDirectory,
    TunnelKeyRef, TunnelRef, keypair_from_secret_bytes, public_key_of, recover_pending_ops,
};

fn test_b64_key(b: u8) -> String {
    let mut k = [0u8; 32];
    k[0] = b;
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, k)
}

struct FakeProtonApi {
    sessions: usize,
    refreshes: usize,
    fail_cert_401: usize,
    logicals: Vec<ProtonLogicalServer>,
    last_cert_pem: String,
}

impl Default for FakeProtonApi {
    fn default() -> Self {
        Self {
            sessions: 0,
            refreshes: 0,
            fail_cert_401: 0,
            last_cert_pem: String::new(),
            logicals: vec![
                ProtonLogicalServer {
                    name: "NL-FREE#1".to_owned(),
                    exit_country: "nl".to_owned(),
                    city: "Amsterdam".to_owned(),
                    tier: 0,
                    status: 1,
                    load: 50,
                    servers: vec![
                        ProtonLogicalEntry {
                            entry_ip: "203.0.113.10".to_owned(),
                            x25519_public_key: test_b64_key(1),
                            status: 1,
                        },
                        ProtonLogicalEntry {
                            entry_ip: "203.0.113.11".to_owned(),
                            x25519_public_key: test_b64_key(9),
                            status: 1,
                        },
                    ],
                },
                ProtonLogicalServer {
                    name: "JP-FREE#2".to_owned(),
                    exit_country: "JP".to_owned(),
                    city: String::new(),
                    tier: 0,
                    status: 1,
                    load: 20,
                    servers: vec![ProtonLogicalEntry {
                        entry_ip: "203.0.113.20".to_owned(),
                        x25519_public_key: test_b64_key(2),
                        status: 1,
                    }],
                },
                ProtonLogicalServer {
                    name: "CH#1".to_owned(),
                    exit_country: "CH".to_owned(),
                    city: String::new(),
                    tier: 2, // платный — должен отфильтроваться
                    status: 1,
                    load: 5,
                    servers: vec![ProtonLogicalEntry {
                        entry_ip: "203.0.113.40".to_owned(),
                        x25519_public_key: test_b64_key(4),
                        status: 1,
                    }],
                },
                ProtonLogicalServer {
                    name: "FR-FREE#5".to_owned(),
                    exit_country: "FR".to_owned(),
                    city: String::new(),
                    tier: 0,
                    status: 1,
                    load: 10,
                    servers: vec![ProtonLogicalEntry {
                        entry_ip: "10.0.0.1".to_owned(), // RFC1918 — должен отфильтроваться
                        x25519_public_key: test_b64_key(6),
                        status: 1,
                    }],
                },
            ],
        }
    }
}

impl ProtonApiClient for FakeProtonApi {
    fn fetch_guest_session(&mut self) -> Result<ProtonGuestSession, ProtonApiError> {
        self.sessions += 1;
        Ok(ProtonGuestSession {
            uid: format!("uid-{}", self.sessions),
            access_token: format!("at-{}", self.sessions),
            refresh_token: format!("rt-{}", self.sessions),
        })
    }

    fn refresh_access_token(
        &mut self,
        _secrets: &ProtonSecrets,
    ) -> Result<(String, Option<String>), ProtonApiError> {
        self.refreshes += 1;
        Ok((
            format!("at-refreshed-{}", self.refreshes),
            Some(format!("rt-refreshed-{}", self.refreshes)),
        ))
    }

    fn register_certificate(
        &mut self,
        _secrets: &ProtonSecrets,
        cert_pem: &str,
    ) -> Result<ProtonCertInfo, ProtonApiError> {
        if self.fail_cert_401 > 0 {
            self.fail_cert_401 -= 1;
            return Err(ProtonApiError {
                status: 401,
                code: 401,
                message: "Invalid access token".to_owned(),
            });
        }
        self.last_cert_pem = cert_pem.to_owned();
        Ok(ProtonCertInfo {
            expiration_unix: 4_102_444_800,
            refresh_unix: 4_102_358_400,
        })
    }

    fn fetch_logicals(
        &mut self,
        _secrets: &ProtonSecrets,
    ) -> Result<Vec<ProtonLogicalServer>, ProtonApiError> {
        Ok(self.logicals.clone())
    }
}

#[derive(Default)]
struct FakeProtonTunnels {
    tunnels: BTreeMap<String, TunnelRef>,
    swaps: Vec<(TargetMode, String, String, SwapOptions)>,
    swap_error: Option<String>,
    apply_on_error: bool,
    next_id: u32,
}

impl TunnelDirectory for FakeProtonTunnels {
    fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
        Ok(self.tunnels.values().cloned().collect())
    }

    fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
        Ok(self
            .tunnels
            .values()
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
            .get(id)
            .filter(|t| t.mode == mode)
            .cloned()
            .ok_or_else(|| FreeVpnError::InvalidInput("не найден".to_owned()))
    }

    fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError> {
        Ok(Vec::new())
    }

    fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError> {
        Ok(Vec::new())
    }

    fn create_tunnel(
        &mut self,
        mode: TargetMode,
        name: &str,
        conf: &str,
    ) -> Result<TunnelRef, FreeVpnError> {
        self.next_id += 1;
        let id = format!("pv-{}", self.next_id);
        let priv_k = conf
            .lines()
            .find_map(|l| l.strip_prefix("PrivateKey = "))
            .unwrap_or("");
        let local_pub = public_key_of(priv_k).unwrap_or_default();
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
        let t = TunnelRef {
            mode,
            id: id.clone(),
            name: name.to_owned(),
            iface: format!("nwg{}", self.next_id),
            endpoint,
            address_v4: "10.2.0.2".to_owned(),
            local_public_key: local_pub,
            peer_public_key: peer_pub,
            is_warp: false,
            is_proton: true,
            running: true,
            protected: false,
            protect_reason: String::new(),
        };
        self.tunnels.insert(id, t.clone());
        Ok(t)
    }

    fn swap_endpoint(
        &mut self,
        mode: TargetMode,
        id: &str,
        endpoint: &str,
        opts: &SwapOptions,
    ) -> Result<(), FreeVpnError> {
        if let Some(msg) = &self.swap_error {
            if self.apply_on_error
                && let Some(t) = self.tunnels.get_mut(id)
            {
                t.endpoint = endpoint.to_owned();
                if let Some(pk) = &opts.peer_public_key {
                    t.peer_public_key = pk.clone();
                }
            }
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
        _mode: TargetMode,
        _id: &str,
        _new_name: &str,
    ) -> Result<(), FreeVpnError> {
        Ok(())
    }
}

// ── ProtonVPN (B53–B60, B66) ────────────────────────────────────

#[test]
fn b53_to_b60_b66_proton_keys_connect_refresh_import_apply_and_delete() {
    // B53: из одного seed выводятся согласованные X25519 WG ключ и Ed25519 SPKI PEM.
    let mut seed = [0u8; 32];
    seed[5] = 7;
    let derived = derive_proton_keys(&seed).expect("derive");
    assert_eq!(public_key_of(&derived.wg_private_key).unwrap(), derived.wg_public_key);
    assert!(derived.cert_public_pem.starts_with("-----BEGIN PUBLIC KEY-----\n"));
    assert!(derived.cert_public_pem.ends_with("-----END PUBLIC KEY-----\n"));

    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeProtonApi::default();
    let mut tunnels = FakeProtonTunnels::default();

    // B54 / MODULES.md §9: некорректный интерфейс или неполная пара (interface без dns / dns без interface)
    // отклоняются 400 invalid_input без вызова API.
    let err = store
        .try_update(|d| {
            ProtonService::connect(
                d,
                &mut api,
                &tunnels,
                &ProtonConnectRequest {
                    ifname: "bad/if".to_owned(),
                    dns: vec!["1.1.1.1".to_owned()],
                },
                seed,
                100,
            )
        })
        .expect_err("invalid interface");
    assert_eq!(err.code(), "freevpn.invalid_input");
    assert_eq!(api.sessions, 0);

    let err_no_dns = store
        .try_update(|d| {
            ProtonService::connect(
                d,
                &mut api,
                &tunnels,
                &ProtonConnectRequest {
                    ifname: "opkgtun0".to_owned(),
                    dns: Vec::new(),
                },
                seed,
                100,
            )
        })
        .expect_err("interface without dns rejected");
    assert_eq!(err_no_dns.code(), "freevpn.invalid_input");
    assert_eq!(api.sessions, 0);

    let err_no_iface = store
        .try_update(|d| {
            ProtonService::connect(
                d,
                &mut api,
                &tunnels,
                &ProtonConnectRequest {
                    ifname: String::new(),
                    dns: vec!["1.1.1.1".to_owned()],
                },
                seed,
                100,
            )
        })
        .expect_err("dns without interface rejected");
    assert_eq!(err_no_iface.code(), "freevpn.invalid_input");
    assert_eq!(api.sessions, 0);

    // B53/B66: официальное гостевое подключение сохраняет серверы, публичная карточка без секретов.
    let pub_acct = store
        .try_update(|d| {
            ProtonService::connect(
                d,
                &mut api,
                &tunnels,
                &ProtonConnectRequest::default(),
                seed,
                100,
            )
        })
        .expect("connect");
    assert_eq!(pub_acct.public_key, derived.wg_public_key);
    assert_eq!(api.last_cert_pem, derived.cert_public_pem);
    assert_eq!(pub_acct.servers.len(), 2);
    assert_eq!(pub_acct.servers[0].name, "JP-FREE#2"); // load 20 < load 50
    assert_eq!(pub_acct.servers[1].name, "NL-FREE#1");
    assert_eq!(pub_acct.servers[1].country, "NL");

    let json = serde_json::to_string(&pub_acct).expect("json");
    for secret in ["privateKey", "accessToken", "refreshToken", "seed", "at-1", "rt-1"] {
        assert!(!json.contains(secret), "утечка секрета Proton: {json}");
    }

    // B56: при 401 refresh однократно обновляет access_token через /auth/v4/refresh.
    api.fail_cert_401 = 1;
    let refreshed = store
        .try_update(|d| ProtonService::refresh(d, &mut api, 200))
        .expect("refresh");
    assert_eq!(api.refreshes, 1);
    assert_eq!(refreshed.servers.len(), 2);
    assert_eq!(
        store.data().proton.as_ref().unwrap().secrets.access_token,
        "at-refreshed-1"
    );

    // B58: обновление ping в памяти пересортировывает серверы.
    let mut servers = refreshed.servers;
    ProtonService::apply_ping_results(
        &mut servers,
        &BTreeMap::from([
            ("203.0.113.10".to_owned(), 12),
            ("203.0.113.20".to_owned(), 80),
        ]),
    );
    assert_eq!(servers[0].name, "NL-FREE#1");
    assert_eq!(servers[0].ping_ms, 12);

    // B60: create + swap обновляет и endpoint, и peer_public_key; второй туннель на том же ключе запрещён.
    let created = store
        .try_update(|d| {
            ProtonService::apply(
                d,
                &mut tunnels,
                &ProtonApplyRequest {
                    action: "create".to_owned(),
                    mode: TargetMode::Native,
                    target_id: String::new(),
                    name: "ProtonVPN".to_owned(),
                    endpoint: "203.0.113.20:51820".to_owned(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: true,
                    filters: None,
                },
                1,
            )
        })
        .expect("create proton");
    assert!(store.is_owned(&created.tunnel_id));

    let dup_err = store
        .try_update(|d| {
            ProtonService::apply(
                d,
                &mut tunnels,
                &ProtonApplyRequest {
                    action: "create".to_owned(),
                    mode: TargetMode::Kernel,
                    target_id: String::new(),
                    name: "Proton 2".to_owned(),
                    endpoint: "203.0.113.10:51820".to_owned(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                },
                2,
            )
        })
        .expect_err("второй туннель на ключе Proton");
    assert_eq!(dup_err.code(), "freevpn.key_in_use");

    store
        .try_update(|d| {
            ProtonService::apply(
                d,
                &mut tunnels,
                &ProtonApplyRequest {
                    action: "swap".to_owned(),
                    mode: TargetMode::Native,
                    target_id: created.tunnel_id.clone(),
                    name: String::new(),
                    endpoint: "203.0.113.10:51820".to_owned(),
                    protocol: String::new(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                },
                3,
            )
        })
        .expect("swap proton");
    assert_eq!(
        tunnels.swaps[0].3.peer_public_key.as_deref(),
        Some(test_b64_key(1).as_str())
    );

    // B59: удаление при занятом ключе → 409 key_in_use.
    assert_eq!(
        store
            .try_update(|d| ProtonService::delete(d, &tunnels))
            .expect_err("key in use")
            .code(),
        "freevpn.key_in_use"
    );

    // B55/B57: импорт .conf без токенов и отказ refresh с 409 proton_no_session.
    tunnels.tunnels.clear();
    store
        .try_update(|d| ProtonService::delete(d, &tunnels))
        .expect("delete ok");
    assert!(store.data().proton.is_none());

    let (priv_c, _) = keypair_from_secret_bytes([9u8; 32]);
    let conf = format!(
        "[Interface]\nPrivateKey = {priv_c}\nAddress = 10.2.0.2/32\n[Peer]\n# NL-FREE#149\nPublicKey = {}\nEndpoint = 169.150.218.137:51820\n",
        test_b64_key(5)
    );
    let (pk, srv) = parse_proton_conf(&conf).expect("parse conf");
    assert_eq!(pk, priv_c);
    assert_eq!(srv.name, "NL-FREE#149");
    assert_eq!(srv.country, "NL");
    assert!(parse_proton_conf(&conf.replace("169.150.218.137:51820", "node.example:51820")).is_err());

    let imp_req = ProtonImportRequest { confs: vec![conf] };
    assert!(!format!("{imp_req:?}").contains(&priv_c));
    store
        .try_update(|d| ProtonService::import(d, &tunnels, &imp_req, 300))
        .expect("import ok");
    let no_sess = store
        .try_update(|d| ProtonService::refresh(d, &mut api, 301))
        .expect_err("no session");
    assert_eq!(no_sess.code(), "freevpn.proton_no_session");
    assert_eq!(no_sess.http_status(), 409);

    // Фильтр free_servers сам по себе.
    assert_eq!(filter_free_servers(&api.logicals).len(), 2);
}

// B41, B42, B60: двухфазное безопасное создание/обновление ProtonVPN,
// отказ для чужих/pending/Native+WG и сверка (endpoint + peer_public_key) при восстановлении.
#[test]
fn b41_b42_b60_proton_safe_swap_pending_recovery_and_failed_persist() {
    let mut seed = [0u8; 32];
    seed[7] = 19;
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeProtonApi::default();
    let mut tunnels = FakeProtonTunnels::default();

    store
        .try_update(|d| {
            ProtonService::connect(
                d,
                &mut api,
                &tunnels,
                &ProtonConnectRequest::default(),
                seed,
                100,
            )
        })
        .expect("connect");

    // 1. execute_create + сбой сохранения диска → идемпотентный повтор commit_to_data без дубликата туннеля.
    let create_req = ProtonApplyRequest {
        action: "create".to_owned(),
        mode: TargetMode::Native,
        target_id: String::new(),
        name: "ProtonVPN".to_owned(),
        endpoint: "203.0.113.20:51820".to_owned(),
        protocol: "awg".to_owned(),
        awg: None,
        enable_autopilot: true,
        filters: None,
    };
    let created_plan = ProtonService::execute_create(store.data(), &mut tunnels, &create_req, 200)
        .expect("execute_create");
    let tun_id = created_plan.apply_result().tunnel_id.clone();

    store.backend_mut().fail_next_save = Some("disk full".to_owned());
    assert_eq!(
        store
            .update(|d| created_plan.commit_to_data(d, 5))
            .expect_err("500")
            .http_status(),
        500
    );
    assert!(!store.is_owned(&tun_id));

    let committed = store
        .update(|d| created_plan.commit_to_data(d, 5))
        .expect("commit retry");
    assert_eq!(committed.tunnel_id, tun_id);
    assert!(store.is_owned(&tun_id));
    assert_eq!(tunnels.tunnels.len(), 1);

    // 2. Отказ для Native + WG на swap (400 incompatible_protocol) и пустого target_id (400).
    let bad_proto = ProtonService::prepare_swap(
        store.data(),
        &tunnels,
        &ProtonApplyRequest {
            action: "swap".to_owned(),
            mode: TargetMode::Native,
            target_id: tun_id.clone(),
            name: String::new(),
            endpoint: "203.0.113.10:51820".to_owned(),
            protocol: "wg".to_owned(),
            awg: None,
            enable_autopilot: false,
            filters: None,
        },
        210,
    )
    .expect_err("native wg");
    assert_eq!(bad_proto.code(), "freevpn.incompatible_protocol");

    // 3. Двухфазный swap с неопределённым TunnelsUnavailable: роутер применил endpoint + peer_public_key.
    let swap_req = ProtonApplyRequest {
        action: "swap".to_owned(),
        mode: TargetMode::Native,
        target_id: tun_id.clone(),
        name: String::new(),
        endpoint: "203.0.113.10:51820".to_owned(),
        protocol: String::new(),
        awg: None,
        enable_autopilot: false,
        filters: None,
    };
    let prepared = ProtonService::prepare_swap(store.data(), &tunnels, &swap_req, 220)
        .expect("prepare proton swap");
    store
        .try_update(|d| prepared.record_pending(d))
        .expect("record pending");

    // Пока pending активен, повторный swap отклоняется с 409 conflict.
    let conflict = ProtonService::prepare_swap(store.data(), &tunnels, &swap_req, 225)
        .expect_err("conflict");
    assert_eq!(conflict.http_status(), 409);

    tunnels.swap_error = Some("504 timeout".to_owned());
    tunnels.apply_on_error = true;
    let err = prepared
        .execute(store.data(), &mut tunnels)
        .expect_err("ambiguous");
    assert!(matches!(err, SwapExecError::Ambiguous { .. }));
    tunnels.swap_error = None;
    tunnels.apply_on_error = false;

    // Если на роутере совпал endpoint, но peer_public_key не совпал → Superseded, а не AppliedOnRouter!
    tunnels.tunnels.get_mut(&tun_id).unwrap().peer_public_key = "wrong-peer-key".to_owned();
    let wrong_key_plan = recover_pending_ops(store.data(), &tunnels);
    assert!(matches!(
        wrong_key_plan.entries[0].outcome,
        PendingOpOutcome::Superseded { .. }
    ));

    // С верным peer_public_key → AppliedOnRouter и чистое снятие pending_ops.
    tunnels.tunnels.get_mut(&tun_id).unwrap().peer_public_key = test_b64_key(1);
    let ok_plan = recover_pending_ops(store.data(), &tunnels);
    assert_eq!(
        ok_plan.entries[0].outcome,
        PendingOpOutcome::AppliedOnRouter {
            endpoint: "203.0.113.10:51820".to_owned()
        }
    );
    store
        .update(|d| ok_plan.apply_to_data(d))
        .expect("clear pending");
    assert!(store.data().pending_ops.is_empty());
}

// Регрессия Review 3 (ProtonVPN):
// - конкурентный PreparedProtonSwap::record_pending возвращает 409 и не затирает первый pending;
// - abort_pending второго не удаляет первый pending;
// - восстановление ProtonCreate при отсутствии data.proton сигнализирует CreateRecoveredWithoutAccount.
#[test]
fn review3_proton_concurrent_pending_and_create_recovery_without_account() {
    let mut seed = [0u8; 32];
    seed[3] = 42;
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    let mut api = FakeProtonApi::default();
    let mut tunnels = FakeProtonTunnels::default();

    store
        .try_update(|d| {
            ProtonService::connect(
                d,
                &mut api,
                &tunnels,
                &ProtonConnectRequest::default(),
                seed,
                100,
            )
        })
        .expect("connect");

    let create_req = ProtonApplyRequest {
        action: "create".to_owned(),
        mode: TargetMode::Native,
        target_id: String::new(),
        name: "ProtonVPN".to_owned(),
        endpoint: "203.0.113.20:51820".to_owned(),
        protocol: "awg".to_owned(),
        awg: None,
        enable_autopilot: false,
        filters: None,
    };
    let created_plan = ProtonService::execute_create(store.data(), &mut tunnels, &create_req, 200)
        .expect("create");
    let tun_id = store
        .update(|d| created_plan.commit_to_data(d, 7))
        .expect("commit")
        .tunnel_id;

    // 1. Два конкурентных prepare_swap на одном снимке.
    let req1 = ProtonApplyRequest {
        action: "swap".to_owned(),
        mode: TargetMode::Native,
        target_id: tun_id.clone(),
        name: String::new(),
        endpoint: "203.0.113.10:51820".to_owned(),
        protocol: String::new(),
        awg: None,
        enable_autopilot: false,
        filters: None,
    };
    let prep1 = ProtonService::prepare_swap(store.data(), &tunnels, &req1, 300).expect("prep1");
    let prep2 = ProtonService::prepare_swap(store.data(), &tunnels, &req1, 305).expect("prep2");

    store
        .try_update(|d| prep1.record_pending(d))
        .expect("record 1");
    let conflict = store
        .try_update(|d| prep2.record_pending(d))
        .expect_err("second record must conflict");
    assert_eq!(conflict.http_status(), 409);
    assert_eq!(conflict.code(), "freevpn.conflict");
    assert_eq!(
        store
            .data()
            .pending_op_for(TargetMode::Native, &tun_id)
            .expect("first preserved")
            .started_at_unix,
        300
    );

    assert!(!store.update(|d| prep2.abort_pending(d)).expect("abort 2"));
    assert!(store.data().has_pending_op(TargetMode::Native, &tun_id));
    assert!(store.update(|d| prep1.abort_pending(d)).expect("abort 1"));
    assert!(store.data().pending_ops.is_empty());

    // 2. Восстановление ProtonCreate без сохранённого data.proton → CreateRecoveredWithoutAccount.
    tunnels.tunnels.insert(
        "pv-orphan".to_owned(),
        TunnelRef {
            mode: TargetMode::Native,
            id: "pv-orphan".to_owned(),
            name: "ProtonVPN".to_owned(),
            iface: "nwg9".to_owned(),
            endpoint: "203.0.113.20:51820".to_owned(),
            address_v4: "10.2.0.2".to_owned(),
            local_public_key: "orphan-proton-pub".to_owned(),
            peer_public_key: test_b64_key(2),
            is_warp: false,
            is_proton: true,
            running: true,
            protected: false,
            protect_reason: String::new(),
        },
    );
    store
        .update(|d| {
            d.proton = None;
            d.upsert_pending_op(PendingTunnelOp {
                kind: PendingOpKind::ProtonCreate,
                target_mode: TargetMode::Native,
                target_id: "pv-orphan".to_owned(),
                profile_id: String::new(),
                old_endpoint: String::new(),
                target_endpoint: "203.0.113.20:51820".to_owned(),
                target_peer_public_key: test_b64_key(2),
                target_name: "ProtonVPN".to_owned(),
                started_at_unix: 400,
                tunnel_applied: true,
            });
        })
        .expect("seed orphan proton create");

    let plan = recover_pending_ops(store.data(), &tunnels);
    assert_eq!(plan.entries.len(), 1);
    assert_eq!(
        plan.entries[0].outcome,
        PendingOpOutcome::CreateRecoveredWithoutAccount {
            endpoint: "203.0.113.20:51820".to_owned()
        }
    );
    store
        .update(|d| plan.apply_to_data(d))
        .expect("apply recovery");
    assert!(store.is_owned("pv-orphan"));
    assert!(store.data().pending_ops.is_empty());
}
