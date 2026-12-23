//! Автономный парный набор тестов паритета Go/Rust для провайдера ProtonVPN,
//! профилей, конфигурации, фильтрации, общих решений автопилота и оркестратора (parity9).
//!
//! Зеркальный файл на стороне Go: `internal/warpscout/parity9_proton_test.go`.
//! Без файлового I/O, сокетов, подпроцессов, таймеров и RNG.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;

use awgm_mod_freevpn::autopilot::{
    AutopilotEngine, PingCheckEvent, TraceResult, WarpSwapScanner, WatchState, evaluate_trace,
    parse_trace,
};
use awgm_mod_freevpn::error::{FreeVpnError, exit_code};
use awgm_mod_freevpn::orchestrator::{
    AutopilotOrchestrator, CoreEvent, CoreRuntime, ModuleEvent, OwnedPutGuard, WanStatus,
};
use awgm_mod_freevpn::proton::{
    PROTON_MAX_CONFS, PROTON_MAX_SERVERS, PROTON_TUNNEL_IPV4, ProtonAccount, ProtonApiClient,
    ProtonApiError, ProtonApplyRequest, ProtonCertInfo, ProtonConnectRequest, ProtonGuestSession,
    ProtonImportRequest, ProtonLogicalEntry, ProtonLogicalServer, ProtonSecrets, ProtonServer,
    ProtonService, ProtonSource, derive_proton_keys, filter_free_servers, keep_ping,
    parse_proton_conf, select_proton_candidates, sort_proton_servers,
};
use awgm_mod_freevpn::scanner::Hit;
use awgm_mod_freevpn::store::{
    DATA_SCHEMA_VERSION, MAX_HISTORY, ModuleData, ModuleStore, StoreLoadError, decode_module_data,
};
use awgm_mod_freevpn::warp::{
    AwgParams, ConfOptions, DEFAULT_MTU, Filters, FreeVpnConfig, ObfuscationSource,
    PendingOpOutcome, Profile, ProfileMode, Protocol, ProviderKind, SwapEvent, SwapOptions,
    TargetMode, TokenOrigin, TunnelDirectory, TunnelKeyRef, TunnelRef, WARP_PEER_PUBLIC_KEY,
    WarpAccount, build_conf_with_options, normalize_config, normalize_filters, normalize_profile,
    public_key_of,
};

const P9_SYNTH_UID: &str = "uid-synth-p9-001";
const P9_SYNTH_ACCESS: &str = "at-synth-p9-002";
const P9_SYNTH_REFRESH: &str = "rt-synth-p9-003";
const P9_NOW_UNIX: i64 = 1_700_000_000;

fn p9_seed_a() -> [u8; 32] {
    let mut seed = [0u8; 32];
    for (i, b) in seed.iter_mut().enumerate() {
        *b = 0x11 + (i as u8);
    }
    seed
}

fn p9_seed_b() -> [u8; 32] {
    let mut seed = [0u8; 32];
    seed[5] = 0x07;
    seed
}

fn p9_repeated_key_b64(b: u8) -> String {
    B64_STD.encode([b; 32])
}

fn p9_bytes_b64(raw: &[u8]) -> String {
    B64_STD.encode(raw)
}

fn p9_assert_no_secret_leak(label: &str, text: &str, secrets: &[&str]) {
    for (idx, sec) in secrets.iter().enumerate() {
        assert!(
            sec.is_empty() || !text.contains(sec),
            "{label}: output leaked synthetic secret #{}",
            idx + 1,
        );
    }
}

fn p9_redact_conf(conf: &str) -> String {
    conf.split('\n')
        .map(|line| {
            if line.starts_with("PrivateKey = ") {
                "PrivateKey = <redacted>"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn p9_sample_servers() -> Vec<ProtonServer> {
    vec![
        ProtonServer {
            name: "NL-FREE#1".to_owned(),
            country: "NL".to_owned(),
            city: "Amsterdam".to_owned(),
            load: 50,
            endpoint: "203.0.113.10:51820".to_owned(),
            public_key: p9_repeated_key_b64(0x21),
            ping_ms: 15,
        },
        ProtonServer {
            name: "JP-FREE#2".to_owned(),
            country: "JP".to_owned(),
            city: "Tokyo".to_owned(),
            load: 20,
            endpoint: "203.0.113.20:51820".to_owned(),
            public_key: p9_repeated_key_b64(0x22),
            ping_ms: 40,
        },
        ProtonServer {
            name: "US-FREE#3".to_owned(),
            country: "US".to_owned(),
            city: "New York".to_owned(),
            load: 10,
            endpoint: "203.0.113.30:51820".to_owned(),
            public_key: p9_repeated_key_b64(0x23),
            ping_ms: 0,
        },
    ]
}

fn p9_make_account(source: ProtonSource) -> ProtonAccount {
    let seed = p9_seed_a();
    let derived = derive_proton_keys(&seed).expect("derive_proton_keys");
    let secrets = if source == ProtonSource::Free {
        ProtonSecrets {
            seed: B64_STD.encode(seed),
            private_key: derived.wg_private_key.clone(),
            uid: P9_SYNTH_UID.to_owned(),
            access_token: P9_SYNTH_ACCESS.to_owned(),
            refresh_token: P9_SYNTH_REFRESH.to_owned(),
        }
    } else {
        ProtonSecrets {
            seed: String::new(),
            private_key: derived.wg_private_key.clone(),
            uid: String::new(),
            access_token: String::new(),
            refresh_token: String::new(),
        }
    };
    ProtonAccount {
        source,
        public_key: derived.wg_public_key.clone(),
        cert_expires_unix: 0,
        cert_refresh_unix: 0,
        servers: p9_sample_servers(),
        servers_at_unix: P9_NOW_UNIX,
        secrets,
    }
}

#[derive(Default)]
struct P9MemStore {
    data: ModuleData,
    fail_next: Option<String>,
    save_attempts: usize,
    fail_on_save_index: Option<(usize, String)>,
}

impl ModuleStore for P9MemStore {
    fn data(&self) -> &ModuleData {
        &self.data
    }

    fn try_update<R, F>(&mut self, mutator: F) -> Result<R, FreeVpnError>
    where
        F: FnOnce(&mut ModuleData) -> Result<R, FreeVpnError>,
    {
        let mut draft = self.data.clone();
        let res = mutator(&mut draft)?;
        self.save_attempts += 1;
        if let Some(msg) = self.fail_next.take() {
            return Err(FreeVpnError::Storage(msg));
        }
        if let Some((target, msg)) = &self.fail_on_save_index
            && self.save_attempts == *target
        {
            let err_msg = msg.clone();
            self.fail_on_save_index = None;
            return Err(FreeVpnError::Storage(err_msg));
        }
        draft.normalize_in_place();
        self.data = draft;
        Ok(res)
    }
}

#[derive(Default)]
struct P9FakeTunnels {
    tunnels: BTreeMap<(TargetMode, String), TunnelRef>,
    created_confs: Vec<String>,
    swaps: Vec<(TargetMode, String, String, SwapOptions)>,
    renames: Vec<(TargetMode, String, String)>,
    swap_unavailable: Option<String>,
    apply_on_unavailable: bool,
    next_id: u32,
}

impl P9FakeTunnels {
    fn add(&mut self, t: TunnelRef) {
        self.tunnels.insert((t.mode, t.id.clone()), t);
    }
}

impl TunnelDirectory for P9FakeTunnels {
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
            .get(&(mode, id.to_owned()))
            .cloned()
            .ok_or_else(|| FreeVpnError::InvalidInput(format!("туннель {id} не найден")))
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
        let id = format!("p9-{}", self.next_id);
        self.created_confs.push(conf.to_owned());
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
            address_v4: PROTON_TUNNEL_IPV4.to_owned(),
            local_public_key: local_pub,
            peer_public_key: peer_pub,
            is_warp: false,
            is_proton: true,
            running: true,
            protected: false,
            protect_reason: String::new(),
        };
        self.add(t.clone());
        Ok(t)
    }

    fn swap_endpoint(
        &mut self,
        mode: TargetMode,
        id: &str,
        endpoint: &str,
        opts: &SwapOptions,
    ) -> Result<(), FreeVpnError> {
        if let Some(msg) = self.swap_unavailable.take() {
            if self.apply_on_unavailable
                && let Some(t) = self.tunnels.get_mut(&(mode, id.to_owned()))
            {
                t.endpoint = endpoint.to_owned();
                if let Some(pk) = &opts.peer_public_key {
                    t.peer_public_key = pk.clone();
                }
            }
            return Err(FreeVpnError::TunnelsUnavailable(msg));
        }
        if let Some(t) = self.tunnels.get_mut(&(mode, id.to_owned())) {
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
        if let Some(t) = self.tunnels.get_mut(&(mode, id.to_owned())) {
            t.name = new_name.to_owned();
        }
        self.renames
            .push((mode, id.to_owned(), new_name.to_owned()));
        Ok(())
    }
}

struct P9NoopScanner;

impl WarpSwapScanner for P9NoopScanner {
    fn is_available(&self) -> bool {
        false
    }
    fn is_busy(&self) -> bool {
        false
    }
    fn scan_for_swap(
        &mut self,
        _account: &WarpAccount,
        _filters: &Filters,
        _base_awg: &AwgParams,
        _exclude_endpoint: &str,
        _scan_iface: &str,
    ) -> Result<Vec<Hit>, FreeVpnError> {
        Err(FreeVpnError::ScannerUnavailable(
            "scanner disabled in proton parity test".to_owned(),
        ))
    }
}

struct P9FakeRuntime {
    wan_up: bool,
    synced_subs: Vec<BTreeSet<String>>,
    reported_owned: Vec<BTreeSet<String>>,
    events: Vec<ModuleEvent>,
}

impl Default for P9FakeRuntime {
    fn default() -> Self {
        Self {
            wan_up: true,
            synced_subs: Vec::new(),
            reported_owned: Vec::new(),
            events: Vec::new(),
        }
    }
}

impl CoreRuntime for P9FakeRuntime {
    fn wan_status(&self) -> Result<WanStatus, FreeVpnError> {
        Ok(WanStatus {
            up: self.wan_up,
            default_iface: "eth2".to_owned(),
        })
    }

    fn sync_pingcheck_subscriptions(
        &mut self,
        tunnel_ids: &BTreeSet<String>,
    ) -> Result<(), FreeVpnError> {
        self.synced_subs.push(tunnel_ids.clone());
        Ok(())
    }

    fn report_owned_tunnels(
        &mut self,
        owned_tunnel_ids: &BTreeSet<String>,
    ) -> Result<(), FreeVpnError> {
        self.reported_owned.push(owned_tunnel_ids.clone());
        Ok(())
    }

    fn publish_event(&mut self, event: ModuleEvent) -> Result<(), FreeVpnError> {
        self.events.push(event);
        Ok(())
    }
}

struct P9FakeProtonApi {
    sessions: usize,
    refreshes: usize,
    empty_session: bool,
    fail_cert_401: usize,
    fail_refresh: bool,
    logicals: Vec<ProtonLogicalServer>,
}

impl Default for P9FakeProtonApi {
    fn default() -> Self {
        Self {
            sessions: 0,
            refreshes: 0,
            empty_session: false,
            fail_cert_401: 0,
            fail_refresh: false,
            logicals: vec![ProtonLogicalServer {
                name: "NL-FREE#1".to_owned(),
                exit_country: "nl".to_owned(),
                city: "Amsterdam".to_owned(),
                tier: 0,
                status: 1,
                load: 20,
                servers: vec![ProtonLogicalEntry {
                    entry_ip: "203.0.113.10".to_owned(),
                    x25519_public_key: p9_repeated_key_b64(0x21),
                    status: 1,
                }],
            }],
        }
    }
}

impl ProtonApiClient for P9FakeProtonApi {
    fn fetch_guest_session(&mut self) -> Result<ProtonGuestSession, ProtonApiError> {
        self.sessions += 1;
        if self.empty_session {
            return Ok(ProtonGuestSession {
                uid: String::new(),
                access_token: String::new(),
                refresh_token: String::new(),
            });
        }
        Ok(ProtonGuestSession {
            uid: format!("{P9_SYNTH_UID}-{}", self.sessions),
            access_token: format!("{P9_SYNTH_ACCESS}-{}", self.sessions),
            refresh_token: format!("{P9_SYNTH_REFRESH}-{}", self.sessions),
        })
    }

    fn refresh_access_token(
        &mut self,
        _secrets: &ProtonSecrets,
    ) -> Result<(String, Option<String>), ProtonApiError> {
        self.refreshes += 1;
        if self.fail_refresh {
            return Err(ProtonApiError {
                status: 401,
                code: 10013,
                message: "Invalid refresh token".to_owned(),
            });
        }
        Ok((
            format!("{P9_SYNTH_ACCESS}-ref-{}", self.refreshes),
            Some(format!("{P9_SYNTH_REFRESH}-ref-{}", self.refreshes)),
        ))
    }

    fn register_certificate(
        &mut self,
        _secrets: &ProtonSecrets,
        _cert_pem: &str,
    ) -> Result<ProtonCertInfo, ProtonApiError> {
        if self.fail_cert_401 > 0 {
            self.fail_cert_401 -= 1;
            return Err(ProtonApiError {
                status: 401,
                code: 401,
                message: "Invalid access token".to_owned(),
            });
        }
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

// C01: Детерминированный вывод X25519 WG и Ed25519 SPKI PEM ключей из 32-байтового seed + негативные длины.
#[test]
fn parity9_proton_c01_derive_proton_keys() {
    let derived_a = derive_proton_keys(&p9_seed_a()).expect("derive seed A");
    assert_eq!(
        derived_a.wg_private_key,
        "cEaZ3IAGdHMG67W4Q4O4hQVvkzXRh5CsgsqhMr3n4Us="
    );
    assert_eq!(
        derived_a.wg_public_key,
        "wjF5McRvhS+PonQUvcs4QnvA9kQD/JFiWXCuXpC7TEc="
    );
    assert_eq!(
        derived_a.cert_public_pem,
        "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA7VSln7GsOlEjk1E2KUG4aOhaYOPXskhdgogh3Hppwnk=\n-----END PUBLIC KEY-----\n"
    );
    assert_eq!(
        public_key_of(&derived_a.wg_private_key).expect("pub A"),
        derived_a.wg_public_key
    );

    let derived_b = derive_proton_keys(&p9_seed_b()).expect("derive seed B");
    assert_eq!(
        public_key_of(&derived_b.wg_private_key).expect("pub B"),
        derived_b.wg_public_key
    );
    assert!(
        derived_b
            .cert_public_pem
            .starts_with("-----BEGIN PUBLIC KEY-----\n")
    );
    assert!(
        derived_b
            .cert_public_pem
            .ends_with("\n-----END PUBLIC KEY-----\n")
    );
    // Debug не должен раскрывать wg_private_key.
    p9_assert_no_secret_leak(
        "ProtonDerivedKeys Debug",
        &format!("{derived_a:?}"),
        &[&derived_a.wg_private_key],
    );

    for bad_len in [0usize, 1, 31, 33, 64] {
        let buf = vec![0u8; bad_len];
        let err = derive_proton_keys(&buf).expect_err("bad seed len");
        assert!(matches!(err, FreeVpnError::InvalidInput(_)));
    }
}

// C02: Разбор `.conf` ProtonVPN (позитивные, граничные и негативные кейсы).
#[test]
fn parity9_proton_c02_parse_proton_conf() {
    let priv_k = p9_repeated_key_b64(0x11);
    let peer_k = p9_repeated_key_b64(0x22);
    let key31 = p9_bytes_b64(&[0x11; 31]);

    let raw = format!(
        "[Interface]\r\n\
         # Router key comment\r\n\
         PrivateKey = {priv_k} ; trailing semicolon\r\n\
         Address = 10.2.0.2/32\r\n\
         \r\n[Peer]\r\n\
         # NL-FREE#149\r\n\
         # second comment ignored\r\n\
         PublicKey = {peer_k} # peer comment\r\n\
         Endpoint = 169.150.218.137:51820 ; ep comment\r\n"
    );
    let (got_priv, srv) = parse_proton_conf(&raw).expect("standard conf");
    assert_eq!(got_priv, priv_k);
    assert_eq!(
        srv,
        ProtonServer {
            name: "NL-FREE#149".to_owned(),
            country: "NL".to_owned(),
            city: String::new(),
            load: 0,
            endpoint: "169.150.218.137:51820".to_owned(),
            public_key: peer_k.clone(),
            ping_ms: 0,
        }
    );

    let raw_ch = format!(
        "[INTERFACE]\nPrivateKey = {priv_k}\n[PEER]\n#   \n### ch#12\nPublicKey = {peer_k}\nEndpoint = 198.51.100.12:51820\n"
    );
    let (_, srv_ch) = parse_proton_conf(&raw_ch).expect("ch#12");
    assert_eq!(srv_ch.name, "ch#12");
    assert_eq!(srv_ch.country, "CH");

    let raw_delim = format!(
        "[Interface]\nPrivateKey = {priv_k}\n[Peer]\n# ---jp-free#9\nPublicKey = {peer_k}\nEndpoint = 198.51.100.13:51820\n"
    );
    let (_, srv_delim) = parse_proton_conf(&raw_delim).expect("delim");
    assert_eq!(srv_delim.name, "---jp-free#9");
    assert_eq!(srv_delim.country, "JP");

    let raw_usa = format!(
        "[Interface]\nPrivateKey = {priv_k}\n[Peer]\n# USA-FREE#1\nPublicKey = {peer_k}\nEndpoint = 198.51.100.14:51820\n"
    );
    let (_, srv_usa) = parse_proton_conf(&raw_usa).expect("USA");
    assert_eq!(srv_usa.name, "USA-FREE#1");
    assert_eq!(srv_usa.country, "");

    let raw_no_comment = format!(
        "[Interface]\nPrivateKey = {priv_k}\n[Peer]\nPublicKey = {peer_k}\nEndpoint = 10.20.30.40:51820\n"
    );
    let (_, srv_no_comment) = parse_proton_conf(&raw_no_comment).expect("no comment");
    assert_eq!(srv_no_comment.name, "10.20.30.40:51820");
    assert_eq!(srv_no_comment.country, "");

    let bad_cases = [
        ("empty", String::new()),
        (
            "missing private key",
            format!("[Interface]\n[Peer]\nPublicKey = {peer_k}\nEndpoint = 198.51.100.1:51820\n"),
        ),
        (
            "31-byte private key",
            format!("[Interface]\nPrivateKey = {key31}\n[Peer]\nPublicKey = {peer_k}\nEndpoint = 198.51.100.1:51820\n"),
        ),
        (
            "missing peer public key",
            format!("[Interface]\nPrivateKey = {priv_k}\n[Peer]\nEndpoint = 198.51.100.1:51820\n"),
        ),
        (
            "invalid peer public key",
            format!("[Interface]\nPrivateKey = {priv_k}\n[Peer]\nPublicKey = not-b64\nEndpoint = 198.51.100.1:51820\n"),
        ),
        (
            "hostname endpoint",
            format!("[Interface]\nPrivateKey = {priv_k}\n[Peer]\nPublicKey = {peer_k}\nEndpoint = node.example:51820\n"),
        ),
        (
            "ipv6 endpoint",
            format!("[Interface]\nPrivateKey = {priv_k}\n[Peer]\nPublicKey = {peer_k}\nEndpoint = [2001:db8::1]:51820\n"),
        ),
        (
            "endpoint missing port",
            format!("[Interface]\nPrivateKey = {priv_k}\n[Peer]\nPublicKey = {peer_k}\nEndpoint = 198.51.100.1\n"),
        ),
        (
            "endpoint port zero",
            format!("[Interface]\nPrivateKey = {priv_k}\n[Peer]\nPublicKey = {peer_k}\nEndpoint = 198.51.100.1:0\n"),
        ),
        (
            "endpoint port 65536",
            format!("[Interface]\nPrivateKey = {priv_k}\n[Peer]\nPublicKey = {peer_k}\nEndpoint = 198.51.100.1:65536\n"),
        ),
    ];
    for (name, bad) in bad_cases {
        let err = parse_proton_conf(&bad).expect_err(name);
        assert!(matches!(err, FreeVpnError::InvalidInput(_)), "case {name}");
        p9_assert_no_secret_leak(name, &err.to_string(), &[&priv_k]);
    }
}

// C03: Фильтрация, дедупликация, сортировка и лимит 200 серверов `filter_free_servers`.
#[test]
fn parity9_proton_c03_filter_free_servers() {
    let k1 = p9_repeated_key_b64(0x01);
    let k2 = p9_repeated_key_b64(0x02);
    let k3 = p9_repeated_key_b64(0x03);
    let k_bad = p9_bytes_b64(&[0x04; 31]);

    let entry = |ip: &str, key: &str, status: i32| ProtonLogicalEntry {
        entry_ip: ip.to_owned(),
        x25519_public_key: key.to_owned(),
        status,
    };

    let logicals = vec![
        ProtonLogicalServer {
            name: " NL-FREE#1 ".to_owned(),
            exit_country: " nl ".to_owned(),
            city: " Amsterdam ".to_owned(),
            tier: 0,
            status: 1,
            load: 50,
            servers: vec![
                entry("203.0.113.10", &k1, 1),
                entry("203.0.113.11", &k2, 1),
            ],
        },
        ProtonLogicalServer {
            name: "DUP-EP-BREAK".to_owned(),
            exit_country: "DE".to_owned(),
            city: String::new(),
            tier: 0,
            status: 1,
            load: 5,
            servers: vec![
                entry("203.0.113.10", &k2, 1),
                entry("203.0.113.99", &k3, 1),
            ],
        },
        ProtonLogicalServer {
            name: "JP-FREE#2".to_owned(),
            exit_country: "jp".to_owned(),
            city: "Tokyo".to_owned(),
            tier: 0,
            status: 1,
            load: 20,
            servers: vec![
                entry("10.0.0.1", &k1, 1),
                entry("127.0.0.1", &k1, 1),
                entry("172.16.0.1", &k1, 1),
                entry("192.168.1.1", &k1, 1),
                entry("100.64.0.1", &k1, 1),
                entry("169.254.169.254", &k1, 1),
                entry("224.0.0.1", &k1, 1),
                entry("0.0.0.0", &k1, 1),
                entry("2001:db8::1", &k1, 1),
                entry("203.0.113.20", &k_bad, 1),
                entry("203.0.113.21", &k2, 0),
                entry(" 203.0.113.22 ", &k2, 1),
            ],
        },
        ProtonLogicalServer {
            name: "US-TIE#1".to_owned(),
            exit_country: "us".to_owned(),
            city: String::new(),
            tier: 0,
            status: 1,
            load: 50,
            servers: vec![entry("203.0.113.30", &k3, 1)],
        },
        ProtonLogicalServer {
            name: "PAID#1".to_owned(),
            exit_country: "CH".to_owned(),
            city: String::new(),
            tier: 2,
            status: 1,
            load: 1,
            servers: vec![entry("203.0.113.40", &k1, 1)],
        },
        ProtonLogicalServer {
            name: "OFFLINE#1".to_owned(),
            exit_country: "FR".to_owned(),
            city: String::new(),
            tier: 0,
            status: 0,
            load: 1,
            servers: vec![entry("203.0.113.50", &k1, 1)],
        },
    ];

    let got = filter_free_servers(&logicals);
    assert_eq!(got.len(), 3);
    assert_eq!(got[0].name, "JP-FREE#2");
    assert_eq!(got[0].country, "JP");
    assert_eq!(got[0].endpoint, "203.0.113.22:51820");
    assert_eq!(got[0].public_key, k2);
    assert_eq!(got[1].name, "NL-FREE#1");
    assert_eq!(got[1].country, "NL");
    assert_eq!(got[1].city, "Amsterdam");
    assert_eq!(got[1].endpoint, "203.0.113.10:51820");
    assert_eq!(got[2].name, "US-TIE#1");
    assert_eq!(got[2].country, "US");
    assert_eq!(got[2].endpoint, "203.0.113.30:51820");

    let many: Vec<ProtonLogicalServer> = (0u32..205)
        .map(|i| ProtonLogicalServer {
            name: format!("FREE#{:03}", i + 1),
            exit_country: "NL".to_owned(),
            city: String::new(),
            tier: 0,
            status: 1,
            load: 205 - i,
            servers: vec![entry(&format!("198.51.100.{}", i + 1), &k1, 1)],
        })
        .collect();
    let capped = filter_free_servers(&many);
    assert_eq!(capped.len(), PROTON_MAX_SERVERS);
    assert_eq!(capped[0].load, 1);
    assert_eq!(capped[capped.len() - 1].load, 200);
}

// C04: Сортировка серверов, перенос пинга `keep_ping` и сброс неответивших узлов в 0 (`apply_ping_results`).
#[test]
fn parity9_proton_c04_sort_keep_ping_and_reset_unresponsive() {
    let mk = |name: &str, ep: &str, load: u32, ping_ms: u32| ProtonServer {
        name: name.to_owned(),
        country: "NL".to_owned(),
        city: String::new(),
        load,
        endpoint: ep.to_owned(),
        public_key: p9_repeated_key_b64(0x01),
        ping_ms,
    };

    let mut list = vec![
        mk("unmeasured-hi", "203.0.113.1:51820", 80, 0),
        mk("slow-tie-a", "203.0.113.2:51820", 30, 45),
        mk("slow-tie-b", "203.0.113.3:51820", 30, 45),
        mk("fast", "203.0.113.4:51820", 90, 12),
        mk("unmeasured-lo", "203.0.113.5:51820", 10, 0),
        mk("slow-lo-load", "203.0.113.6:51820", 15, 45),
    ];
    sort_proton_servers(&mut list);
    let got_names: Vec<&str> = list.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        got_names,
        [
            "fast",
            "slow-lo-load",
            "slow-tie-a",
            "slow-tie-b",
            "unmeasured-lo",
            "unmeasured-hi",
        ]
    );

    let fresh = vec![
        mk("A", "203.0.113.10:51820", 50, 99),
        mk("B", "203.0.113.20:51820", 80, 0),
        mk("C", "203.0.113.30:51820", 10, 0),
    ];
    let old = vec![mk("B-old", "203.0.113.20:51820", 0, 25)];
    let mut merged = keep_ping(fresh, &old);
    assert_eq!(merged[0].name, "B");
    assert_eq!(merged[0].ping_ms, 25);
    assert_eq!(merged[1].name, "C");
    assert_eq!(merged[1].ping_ms, 0);
    assert_eq!(merged[2].name, "A");
    assert_eq!(merged[2].ping_ms, 0);

    // Повторный замер RTT: неответивший B сбрасывается с 25 в 0 и опускается ниже C.
    ProtonService::apply_ping_results(
        &mut merged,
        &BTreeMap::from([("203.0.113.30".to_owned(), 18)]),
    );
    assert_eq!(merged[0].name, "C");
    assert_eq!(merged[0].ping_ms, 18);
    assert_eq!(merged[1].name, "A");
    assert_eq!(merged[1].ping_ms, 0);
    assert_eq!(merged[2].name, "B");
    assert_eq!(merged[2].ping_ms, 0);
}

// C05: Выбор кандидатов автопереключения ProtonVPN (`select_proton_candidates`).
#[test]
fn parity9_proton_c05_select_proton_candidates() {
    let servers = p9_sample_servers();

    let c1 = select_proton_candidates(
        &servers,
        &Filters {
            exclude_colos: vec!["NL".to_owned(), "JP".to_owned()],
            allowed_countries: Vec::new(),
            max_rtt_ms: 5,
            ..Filters::default()
        },
        "203.0.113.10:51820",
    );
    assert_eq!(c1.len(), 2);
    assert_eq!(c1[0].endpoint, "203.0.113.20:51820");
    assert_eq!(c1[1].endpoint, "203.0.113.30:51820");

    let c2 = select_proton_candidates(
        &servers,
        &Filters {
            allowed_countries: vec!["us".to_owned(), "nl".to_owned()],
            ..Filters::default()
        },
        "203.0.113.10:51820",
    );
    assert_eq!(c2.len(), 1);
    assert_eq!(c2[0].endpoint, "203.0.113.30:51820");

    let c3 = select_proton_candidates(
        &servers,
        &Filters {
            allowed_countries: vec!["NL".to_owned()],
            ..Filters::default()
        },
        "203.0.113.10:51820",
    );
    assert!(c3.is_empty());
}

// C06: Генерация `.conf` ProtonVPN (Kernel/Native/WG) и отсутствие секретов в публичном JSON.
#[test]
fn parity9_proton_c06_config_export_and_secret_free_json() {
    let acct = p9_make_account(ProtonSource::Free);
    let srv = acct
        .find_server("203.0.113.20:51820")
        .expect("server present")
        .clone();
    assert!(acct.find_server("198.51.100.99:51820").is_none());

    let tun_acct = acct.to_tunnel_conf_account(&srv);
    let awg = AwgParams {
        signature_profile: "custom".to_owned(),
        jc: 3,
        jmin: 30,
        jmax: 60,
        i1: "<b 0x1122>".to_owned(),
        content_padding: "16-64".to_owned(),
        timing_jitter: true,
        random_trailers: true,
        disable_cookies: true,
        ..AwgParams::default()
    };

    let got_kernel = build_conf_with_options(
        &tun_acct,
        &awg,
        Protocol::Awg,
        &srv.endpoint,
        ConfOptions {
            mtu: DEFAULT_MTU,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: true,
        },
    );
    let want_kernel = format!(
        "[Interface]\n\
         PrivateKey = {}\n\
         Address = 10.2.0.2/32\n\
         DNS = 1.1.1.1, 1.0.0.1\n\
         MTU = 1280\n\
         Jc = 3\n\
         Jmin = 30\n\
         Jmax = 60\n\
         S1 = 0\n\
         S2 = 0\n\
         H1 = 1\n\
         H2 = 2\n\
         H3 = 3\n\
         H4 = 4\n\
         I1 = <b 0x1122>\n\
         ContentPaddingAddition = 16-64\n\
         RekeyAfterTime = 100-120\n\
         RekeyTimeout = 3-7\n\
         RejectAfterTime = 150-180\n\
         KeepaliveTimeout = 5-15\n\
         MaxHandshakeAttempts = 15-20\n\
         RandomTrailers = on\n\
         DisableCookies = on\n\
         \n[Peer]\n\
         PublicKey = {}\n\
         AllowedIPs = 0.0.0.0/0\n\
         Endpoint = {}\n\
         PersistentKeepalive = 25-35\n",
        acct.secrets.private_key, srv.public_key, srv.endpoint
    );
    assert!(
        got_kernel == want_kernel,
        "kernel proton .conf mismatch\n--- got ---\n{}\n--- want ---\n{}",
        p9_redact_conf(&got_kernel),
        p9_redact_conf(&want_kernel)
    );

    let got_native = build_conf_with_options(
        &tun_acct,
        &awg,
        Protocol::Awg,
        &srv.endpoint,
        ConfOptions {
            mtu: DEFAULT_MTU,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: false,
        },
    );
    let want_native = want_kernel.replacen(
        "PersistentKeepalive = 25-35\n",
        "PersistentKeepalive = 25\n",
        1,
    );
    assert_eq!(got_native, want_native);

    let got_wg = build_conf_with_options(
        &tun_acct,
        &awg,
        Protocol::Wg,
        &srv.endpoint,
        ConfOptions {
            mtu: DEFAULT_MTU,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: true,
        },
    );
    let want_wg = format!(
        "[Interface]\n\
         PrivateKey = {}\n\
         Address = 10.2.0.2/32\n\
         DNS = 1.1.1.1, 1.0.0.1\n\
         MTU = 1280\n\
         \n[Peer]\n\
         PublicKey = {}\n\
         AllowedIPs = 0.0.0.0/0\n\
         Endpoint = {}\n\
         PersistentKeepalive = 25\n",
        acct.secrets.private_key, srv.public_key, srv.endpoint
    );
    assert_eq!(got_wg, want_wg);

    let pub_card = acct.to_public();
    assert!(pub_card.has_session);
    let pub_json = serde_json::to_string(&pub_card).expect("serialize public proton");
    p9_assert_no_secret_leak(
        "PublicProtonAccount JSON",
        &pub_json,
        &[
            &acct.secrets.private_key,
            &acct.secrets.seed,
            P9_SYNTH_UID,
            P9_SYNTH_ACCESS,
            P9_SYNTH_REFRESH,
            "privateKey",
            "accessToken",
            "refreshToken",
        ],
    );
    p9_assert_no_secret_leak(
        "ProtonAccount Debug",
        &format!("{acct:?}"),
        &[
            &acct.secrets.private_key,
            &acct.secrets.seed,
            P9_SYNTH_UID,
            P9_SYNTH_ACCESS,
            P9_SYNTH_REFRESH,
        ],
    );
}

// C07: Нормализация фильтров, профилей и конфигурации (single/multi, Proton exclude_colos, adaptive, ports, scan_interface).
#[test]
fn parity9_proton_c07_profile_filter_and_config_normalization() {
    let pp = normalize_profile(Profile {
        id: "p-proton".to_owned(),
        name: " Proton Main ".to_owned(),
        enabled: true,
        target_mode: TargetMode::Native,
        target_id: " pv-1 ".to_owned(),
        provider: ProviderKind::Proton,
        filters: Filters {
            protocol: Protocol::Awg,
            exclude_colos: vec!["dme".to_owned(), "LED".to_owned()],
            allowed_countries: vec![
                " nl ".to_owned(),
                "us".to_owned(),
                "NL".to_owned(),
                String::new(),
                "TOOLONG99".to_owned(),
            ],
            adaptive: true,
            search_seconds: 5,
            ports: vec![0, 51820, 443],
            ..Filters::default()
        },
    });
    assert_eq!(pp.name, "Proton Main");
    assert_eq!(pp.target_id, "pv-1");
    assert_eq!(pp.provider, ProviderKind::Proton);
    assert!(pp.filters.exclude_colos.is_empty());
    assert_eq!(pp.filters.allowed_countries, ["NL", "US"]);
    assert!(pp.filters.adaptive);
    assert_eq!(pp.filters.search_seconds, 12);
    assert_eq!(pp.filters.ports, [51820, 443]);

    let wg_f = normalize_filters(Filters {
        protocol: Protocol::Wg,
        adaptive: true,
        search_seconds: 60,
        ..Filters::default()
    });
    assert!(!wg_f.adaptive);
    assert_eq!(wg_f.search_seconds, 0);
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

    let many_ports: Vec<u16> = (1u16..=300).collect();
    assert_eq!(
        normalize_filters(Filters {
            ports: many_ports,
            ..Filters::default()
        })
        .ports
        .len(),
        256
    );

    let cfg_single = normalize_config(FreeVpnConfig {
        profile_mode: ProfileMode::Single,
        active_profile_id: "p2".to_owned(),
        scan_interface: "eth0;rm".to_owned(),
        profiles: vec![
            Profile {
                id: "p1".to_owned(),
                name: "W1".to_owned(),
                enabled: true,
                target_mode: TargetMode::Kernel,
                target_id: "t1".to_owned(),
                filters: Filters::default(),
                provider: ProviderKind::Warp,
            },
            Profile {
                id: "p2".to_owned(),
                name: "P2".to_owned(),
                enabled: true,
                target_mode: TargetMode::Native,
                target_id: "pv1".to_owned(),
                filters: Filters::default(),
                provider: ProviderKind::Proton,
            },
        ],
        ..FreeVpnConfig::default()
    });
    assert_eq!(cfg_single.scan_interface, "");
    assert_eq!(cfg_single.active_profile_id, "p2");
    assert!(!cfg_single.profiles[0].enabled);
    assert!(cfg_single.profiles[1].enabled);

    let cfg_single_auto = normalize_config(FreeVpnConfig {
        profile_mode: ProfileMode::Single,
        active_profile_id: String::new(),
        scan_interface: " nwg_1.0 ".to_owned(),
        profiles: vec![
            Profile {
                id: "p1".to_owned(),
                name: "W1".to_owned(),
                enabled: false,
                target_mode: TargetMode::Kernel,
                target_id: "t1".to_owned(),
                filters: Filters::default(),
                provider: ProviderKind::Warp,
            },
            Profile {
                id: "p2".to_owned(),
                name: "P2".to_owned(),
                enabled: true,
                target_mode: TargetMode::Native,
                target_id: "pv1".to_owned(),
                filters: Filters::default(),
                provider: ProviderKind::Proton,
            },
            Profile {
                id: "p3".to_owned(),
                name: "W3".to_owned(),
                enabled: true,
                target_mode: TargetMode::Kernel,
                target_id: "t2".to_owned(),
                filters: Filters::default(),
                provider: ProviderKind::Warp,
            },
        ],
        ..FreeVpnConfig::default()
    });
    assert_eq!(cfg_single_auto.scan_interface, "nwg_1.0");
    assert_eq!(cfg_single_auto.active_profile_id, "p2");
    assert!(cfg_single_auto.profiles[1].enabled);
    assert!(!cfg_single_auto.profiles[2].enabled);

    let cfg_single_unknown = normalize_config(FreeVpnConfig {
        profile_mode: ProfileMode::Single,
        active_profile_id: "ghost".to_owned(),
        scan_interface: "a".repeat(33),
        profiles: vec![Profile {
            id: "p1".to_owned(),
            name: "W1".to_owned(),
            enabled: true,
            target_mode: TargetMode::Kernel,
            target_id: "t1".to_owned(),
            filters: Filters::default(),
            provider: ProviderKind::Warp,
        }],
        ..FreeVpnConfig::default()
    });
    assert_eq!(cfg_single_unknown.scan_interface, "");
    assert_eq!(cfg_single_unknown.active_profile_id, "");
    assert!(!cfg_single_unknown.profiles[0].enabled);

    let cfg_multi = normalize_config(FreeVpnConfig {
        profile_mode: ProfileMode::Multi,
        profiles: vec![
            Profile {
                id: "pw".to_owned(),
                name: "W".to_owned(),
                enabled: true,
                target_mode: TargetMode::Kernel,
                target_id: "t1".to_owned(),
                filters: Filters::default(),
                provider: ProviderKind::Warp,
            },
            Profile {
                id: "pp".to_owned(),
                name: "P".to_owned(),
                enabled: true,
                target_mode: TargetMode::Native,
                target_id: "pv1".to_owned(),
                filters: Filters::default(),
                provider: ProviderKind::Proton,
            },
        ],
        ..FreeVpnConfig::default()
    });
    assert!(cfg_multi.profiles[0].enabled);
    assert!(cfg_multi.profiles[1].enabled);
}

// C08: Разбор `/cdn-cgi/trace` и общая оценка (`evaluate_trace`) для Proton и WARP.
#[test]
fn parity9_proton_c08_parse_trace_and_evaluate_decisions() {
    let mut tr = parse_trace("  colo=dme \r\nloc=nl\r\nwarp=off\r\nip=198.51.100.7\r\nmalformed_line\r\n");
    assert_eq!(tr.colo, "DME");
    assert_eq!(tr.loc, "NL");
    assert_eq!(tr.warp, "off");
    assert_eq!(tr.ip, "198.51.100.7");
    tr.latency_ms = 100;

    let f = Filters {
        exclude_colos: vec!["DME".to_owned(), "LED".to_owned()],
        allowed_countries: vec!["nl".to_owned(), "de".to_owned()],
        max_rtt_ms: 100,
        ..Filters::default()
    };

    assert_eq!(evaluate_trace(&tr, &f, true), None);

    let mut tr_bad_country = tr.clone();
    tr_bad_country.loc = "US".to_owned();
    assert_eq!(
        evaluate_trace(&tr_bad_country, &f, true),
        Some(("страна выхода US не из разрешённых".to_owned(), true))
    );

    let mut tr_slow = tr.clone();
    tr_slow.latency_ms = 101;
    assert_eq!(
        evaluate_trace(&tr_slow, &f, true),
        Some(("задержка 101 мс выше лимита 100 мс".to_owned(), false))
    );

    let tr_all_bad = TraceResult {
        colo: "DME".to_owned(),
        loc: "US".to_owned(),
        warp: "off".to_owned(),
        ip: String::new(),
        latency_ms: 500,
    };
    assert_eq!(
        evaluate_trace(&tr_all_bad, &f, false),
        Some(("узел переехал в запрещённый колокейшн DME".to_owned(), true))
    );

    let tr_warp_off = TraceResult {
        colo: "AMS".to_owned(),
        loc: "NL".to_owned(),
        warp: "off".to_owned(),
        ip: String::new(),
        latency_ms: 30,
    };
    assert_eq!(
        evaluate_trace(&tr_warp_off, &f, false),
        Some(("трафик идёт мимо WARP (warp=off)".to_owned(), false))
    );

    for ok_warp in ["on", "plus", ""] {
        let tr_ok = TraceResult {
            colo: "AMS".to_owned(),
            loc: "NL".to_owned(),
            warp: ok_warp.to_owned(),
            ip: String::new(),
            latency_ms: 30,
        };
        assert_eq!(evaluate_trace(&tr_ok, &f, false), None);
    }
}

// C09: `ProtonService::apply` / `execute_create` / `prepare_swap`: конфиг, валидация AWG, автопилот и негативные гарды.
#[test]
fn parity9_proton_c09_proton_apply_create_and_swap_guards() {
    let mut store = P9MemStore::default();
    store
        .update(|d| {
            d.proton = Some(p9_make_account(ProtonSource::Custom));
            d.config.awg = AwgParams {
                signature_profile: "none".to_owned(),
                jc: 4,
                jmin: 40,
                jmax: 70,
                ..AwgParams::default()
            };
            d.owned = vec!["w-1".to_owned(), "prot-1".to_owned()];
        })
        .expect("seed store");

    let mut tunnels = P9FakeTunnels::default();
    tunnels.add(TunnelRef {
        mode: TargetMode::Native,
        id: "w-1".to_owned(),
        name: "WARP".to_owned(),
        iface: "nwg9".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: p9_repeated_key_b64(0x99),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    tunnels.add(TunnelRef {
        mode: TargetMode::Native,
        id: "prot-1".to_owned(),
        name: "Protected".to_owned(),
        iface: "nwg10".to_owned(),
        endpoint: "203.0.113.10:51820".to_owned(),
        address_v4: PROTON_TUNNEL_IPV4.to_owned(),
        local_public_key: p9_repeated_key_b64(0x98),
        peer_public_key: p9_repeated_key_b64(0x21),
        is_warp: false,
        is_proton: true,
        running: true,
        protected: true,
        protect_reason: "system".to_owned(),
    });

    let bad_creates = [
        (
            "native wg",
            ProtonApplyRequest {
                action: "create".to_owned(),
                mode: TargetMode::Native,
                target_id: String::new(),
                name: String::new(),
                endpoint: "203.0.113.20:51820".to_owned(),
                protocol: "wg".to_owned(),
                awg: None,
                enable_autopilot: false,
                filters: None,
            },
            "freevpn.incompatible_protocol",
        ),
        (
            "unknown server",
            ProtonApplyRequest {
                action: "create".to_owned(),
                mode: TargetMode::Native,
                target_id: String::new(),
                name: String::new(),
                endpoint: "198.51.100.77:51820".to_owned(),
                protocol: "awg".to_owned(),
                awg: None,
                enable_autopilot: false,
                filters: None,
            },
            "freevpn.invalid_input",
        ),
        (
            "control char endpoint",
            ProtonApplyRequest {
                action: "create".to_owned(),
                mode: TargetMode::Native,
                target_id: String::new(),
                name: String::new(),
                endpoint: "203.0.113.20:51820\n".to_owned(),
                protocol: "awg".to_owned(),
                awg: None,
                enable_autopilot: false,
                filters: None,
            },
            "freevpn.invalid_input",
        ),
        (
            "invalid awg newline",
            ProtonApplyRequest {
                action: "create".to_owned(),
                mode: TargetMode::Native,
                target_id: String::new(),
                name: String::new(),
                endpoint: "203.0.113.20:51820".to_owned(),
                protocol: "awg".to_owned(),
                awg: Some(AwgParams {
                    signature_profile: "custom".to_owned(),
                    i1: "<b 0x11>\nPostUp=bad".to_owned(),
                    ..AwgParams::default()
                }),
                enable_autopilot: false,
                filters: None,
            },
            "freevpn.invalid_input",
        ),
        (
            "invalid awg content padding",
            ProtonApplyRequest {
                action: "create".to_owned(),
                mode: TargetMode::Native,
                target_id: String::new(),
                name: String::new(),
                endpoint: "203.0.113.20:51820".to_owned(),
                protocol: "awg".to_owned(),
                awg: Some(AwgParams {
                    signature_profile: "none".to_owned(),
                    content_padding: "100-10".to_owned(),
                    ..AwgParams::default()
                }),
                enable_autopilot: false,
                filters: None,
            },
            "freevpn.invalid_input",
        ),
    ];
    for (name, req, want_code) in bad_creates {
        let err = ProtonService::execute_create(store.data(), &mut tunnels, &req, P9_NOW_UNIX)
            .expect_err(name);
        assert_eq!(err.code(), want_code, "case {name}");
    }

    // Успешный create (Kernel + WG, пустое имя -> "ProtonVPN", enable_autopilot=true -> filters.protocol == Wg и exclude_colos пуст).
    let created = store
        .try_update(|d| {
            ProtonService::apply(
                d,
                &mut tunnels,
                &ProtonApplyRequest {
                    action: "create".to_owned(),
                    mode: TargetMode::Kernel,
                    target_id: String::new(),
                    name: String::new(),
                    endpoint: "203.0.113.20:51820".to_owned(),
                    protocol: "wg".to_owned(),
                    awg: None,
                    enable_autopilot: true,
                    filters: Some(Filters {
                        protocol: Protocol::Awg,
                        exclude_colos: vec!["DME".to_owned()],
                        allowed_countries: vec!["jp".to_owned(), "us".to_owned()],
                        ..Filters::default()
                    }),
                },
                0x10,
            )
        })
        .expect("create proton");
    assert_eq!(created.name, "ProtonVPN");
    assert_eq!(created.endpoint, "203.0.113.20:51820");
    assert!(!created.profile_id.is_empty());
    assert!(store.data().is_owned(&created.tunnel_id));
    assert_eq!(tunnels.created_confs.len(), 1);
    assert!(tunnels.created_confs[0].contains("Address = 10.2.0.2/32\n"));
    assert!(
        tunnels.created_confs[0].contains(&format!("PublicKey = {}\n", p9_repeated_key_b64(0x22)))
    );
    assert!(!tunnels.created_confs[0].contains("Jc ="));

    let p_created = store
        .data()
        .config
        .profiles
        .iter()
        .find(|p| p.id == created.profile_id)
        .expect("autopilot profile created");
    assert_eq!(p_created.provider, ProviderKind::Proton);
    assert_eq!(p_created.filters.protocol, Protocol::Wg);
    assert!(p_created.filters.exclude_colos.is_empty());
    assert_eq!(p_created.filters.allowed_countries, ["JP", "US"]);

    // Второй туннель на том же ключе Proton отклоняется с 409 key_in_use.
    let dup_err = store
        .try_update(|d| {
            ProtonService::apply(
                d,
                &mut tunnels,
                &ProtonApplyRequest {
                    action: "create".to_owned(),
                    mode: TargetMode::Native,
                    target_id: String::new(),
                    name: "Proton2".to_owned(),
                    endpoint: "203.0.113.30:51820".to_owned(),
                    protocol: "awg".to_owned(),
                    awg: None,
                    enable_autopilot: false,
                    filters: None,
                },
                0x11,
            )
        })
        .expect_err("duplicate proton key");
    assert_eq!(dup_err.code(), "freevpn.key_in_use");

    // Swap с enable_autopilot=true обновляет Endpoint + PeerPublicKey и перенастраивает профиль автопилота.
    let swapped = store
        .try_update(|d| {
            ProtonService::apply(
                d,
                &mut tunnels,
                &ProtonApplyRequest {
                    action: "swap".to_owned(),
                    mode: TargetMode::Kernel,
                    target_id: created.tunnel_id.clone(),
                    name: String::new(),
                    endpoint: "203.0.113.30:51820".to_owned(),
                    protocol: String::new(),
                    awg: None,
                    enable_autopilot: true,
                    filters: Some(Filters {
                        allowed_countries: vec!["us".to_owned()],
                        ..Filters::default()
                    }),
                },
                0x12,
            )
        })
        .expect("swap proton");
    assert_eq!(swapped.endpoint, "203.0.113.30:51820");
    assert!(!swapped.profile_id.is_empty());
    assert_eq!(tunnels.swaps.len(), 1);
    assert_eq!(
        tunnels.swaps[0].3.peer_public_key.as_deref(),
        Some(p9_repeated_key_b64(0x23).as_str())
    );
    assert_eq!(tunnels.swaps[0].3.protocol, None);
    assert_eq!(tunnels.swaps[0].3.awg, None);
    assert_eq!(store.data().config.profiles.len(), 1);
    assert_eq!(
        store.data().config.profiles[0].filters.allowed_countries,
        ["US"]
    );

    // Негативные гарды swap: WARP туннель, защищённый туннель, сервер не из списка, управляющий символ в endpoint.
    let warp_err = ProtonService::prepare_swap(
        store.data(),
        &tunnels,
        &ProtonApplyRequest {
            action: "swap".to_owned(),
            mode: TargetMode::Native,
            target_id: "w-1".to_owned(),
            name: String::new(),
            endpoint: "203.0.113.10:51820".to_owned(),
            protocol: String::new(),
            awg: None,
            enable_autopilot: false,
            filters: None,
        },
        P9_NOW_UNIX,
    )
    .expect_err("warp target");
    assert_eq!(warp_err.code(), "freevpn.invalid_input");

    let prot_err = ProtonService::prepare_swap(
        store.data(),
        &tunnels,
        &ProtonApplyRequest {
            action: "swap".to_owned(),
            mode: TargetMode::Native,
            target_id: "prot-1".to_owned(),
            name: String::new(),
            endpoint: "203.0.113.20:51820".to_owned(),
            protocol: String::new(),
            awg: None,
            enable_autopilot: false,
            filters: None,
        },
        P9_NOW_UNIX,
    )
    .expect_err("protected target");
    assert_eq!(prot_err.code(), "freevpn.not_owned");

    let unknown_srv_err = ProtonService::prepare_swap(
        store.data(),
        &tunnels,
        &ProtonApplyRequest {
            action: "swap".to_owned(),
            mode: TargetMode::Kernel,
            target_id: created.tunnel_id.clone(),
            name: String::new(),
            endpoint: "198.51.100.88:51820".to_owned(),
            protocol: String::new(),
            awg: None,
            enable_autopilot: false,
            filters: None,
        },
        P9_NOW_UNIX,
    )
    .expect_err("unknown server");
    assert_eq!(unknown_srv_err.code(), "freevpn.invalid_input");

    let ctrl_ep_err = ProtonService::prepare_swap(
        store.data(),
        &tunnels,
        &ProtonApplyRequest {
            action: "swap".to_owned(),
            mode: TargetMode::Kernel,
            target_id: created.tunnel_id,
            name: String::new(),
            endpoint: "203.0.113.10:51820\r".to_owned(),
            protocol: String::new(),
            awg: None,
            enable_autopilot: false,
            filters: None,
        },
        P9_NOW_UNIX,
    )
    .expect_err("control char in swap endpoint");
    assert_eq!(ctrl_ep_err.code(), "freevpn.invalid_input");
}

// C10: Событийный автопилот и оркестратор ProtonVPN: матрица гардов, ровно одна замена,
// отклонение Recovered при несовпадении провайдера, TunnelChanged и TunnelDeleted.
#[test]
fn parity9_proton_c10_autopilot_guards_and_event_orchestration() {
    let base_profile = Profile {
        id: "pp-1".to_owned(),
        name: "ProtonVPN".to_owned(),
        enabled: true,
        target_mode: TargetMode::Native,
        target_id: "pv-1".to_owned(),
        provider: ProviderKind::Proton,
        filters: Filters {
            allowed_countries: vec!["NL".to_owned()],
            ..Filters::default()
        },
    };

    let run_guard = |acct: Option<ProtonAccount>,
                     owned: bool,
                     wan_up: bool,
                     tun_opt: Option<TunnelRef>|
     -> (WatchState, String, Vec<SwapEvent>, usize) {
        let mut store = P9MemStore::default();
        store
            .update(|d| {
                d.proton = acct;
                if owned {
                    d.owned = vec!["pv-1".to_owned()];
                }
                d.config.profile_mode = ProfileMode::Single;
                d.config.active_profile_id = base_profile.id.clone();
                d.config.profiles = vec![base_profile.clone()];
            })
            .expect("seed");
        let mut tunnels = P9FakeTunnels::default();
        if let Some(t) = tun_opt {
            tunnels.add(t);
        }
        let mut scanner = P9NoopScanner;
        let mut runtime = P9FakeRuntime {
            wan_up,
            ..P9FakeRuntime::default()
        };
        let mut orch = AutopilotOrchestrator::from_data(store.data());
        let rep = orch
            .handle_event(
                &CoreEvent::PingCheck(PingCheckEvent::Failed {
                    tunnel_id: "pv-1".to_owned(),
                    reason: "timeout".to_owned(),
                    at_unix: P9_NOW_UNIX,
                }),
                &mut store,
                &mut tunnels,
                &mut scanner,
                &mut runtime,
            )
            .expect("handle failed");
        let ws = &rep.reactions[0].watch_status;
        (
            ws.state,
            ws.message.clone(),
            store.data().history.clone(),
            tunnels.swaps.len(),
        )
    };

    let acct = p9_make_account(ProtonSource::Custom);

    // 1. Чужой туннель (!owned).
    let (st, _, _, sw) = run_guard(Some(acct.clone()), false, true, None);
    assert_eq!(st, WatchState::NotOwned);
    assert_eq!(sw, 0);

    // 2. Нет аккаунта Proton.
    let (st, msg, _, sw) = run_guard(None, true, true, None);
    assert_eq!(st, WatchState::NoAccount);
    assert_eq!(msg, "подключите ProtonVPN");
    assert_eq!(sw, 0);

    // 3. WAN down.
    let (st, msg, _, sw) = run_guard(Some(acct.clone()), true, false, None);
    assert_eq!(st, WatchState::WanDown);
    assert_eq!(msg, "нет подключения к провайдеру");
    assert_eq!(sw, 0);

    // 4. Туннель не найден.
    let (st, _, _, sw) = run_guard(Some(acct.clone()), true, true, None);
    assert_eq!(st, WatchState::TargetMissing);
    assert_eq!(sw, 0);

    // 5. Защищённый туннель.
    let (st, _, _, sw) = run_guard(
        Some(acct.clone()),
        true,
        true,
        Some(TunnelRef {
            mode: TargetMode::Native,
            id: "pv-1".to_owned(),
            name: "ProtonVPN".to_owned(),
            iface: "nwg1".to_owned(),
            endpoint: "203.0.113.10:51820".to_owned(),
            address_v4: PROTON_TUNNEL_IPV4.to_owned(),
            local_public_key: acct.public_key.clone(),
            peer_public_key: p9_repeated_key_b64(0x21),
            is_warp: false,
            is_proton: true,
            running: true,
            protected: true,
            protect_reason: "external".to_owned(),
        }),
    );
    assert_eq!(st, WatchState::Protected);
    assert_eq!(sw, 0);

    // 6. Несоответствие провайдера (WARP туннель на Proton профиле).
    let (st, _, _, sw) = run_guard(
        Some(acct.clone()),
        true,
        true,
        Some(TunnelRef {
            mode: TargetMode::Native,
            id: "pv-1".to_owned(),
            name: "WARP".to_owned(),
            iface: "nwg1".to_owned(),
            endpoint: "162.159.192.1:2408".to_owned(),
            address_v4: "172.16.0.2".to_owned(),
            local_public_key: p9_repeated_key_b64(0x55),
            peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
            is_warp: true,
            is_proton: false,
            running: true,
            protected: false,
            protect_reason: String::new(),
        }),
    );
    assert_eq!(st, WatchState::NotProton);
    assert_eq!(sw, 0);

    // 7. Выключенный туннель.
    let (st, _, _, sw) = run_guard(
        Some(acct.clone()),
        true,
        true,
        Some(TunnelRef {
            mode: TargetMode::Native,
            id: "pv-1".to_owned(),
            name: "ProtonVPN".to_owned(),
            iface: "nwg1".to_owned(),
            endpoint: "203.0.113.10:51820".to_owned(),
            address_v4: PROTON_TUNNEL_IPV4.to_owned(),
            local_public_key: acct.public_key.clone(),
            peer_public_key: p9_repeated_key_b64(0x21),
            is_warp: false,
            is_proton: true,
            running: false,
            protected: false,
            protect_reason: String::new(),
        }),
    );
    assert_eq!(st, WatchState::TargetStopped);
    assert_eq!(sw, 0);

    // 8. Отказ при отсутствии другого подходящего сервера -> SwapEvent с точной ошибкой.
    let (st, _, hist, sw) = run_guard(
        Some(acct.clone()),
        true,
        true,
        Some(TunnelRef {
            mode: TargetMode::Native,
            id: "pv-1".to_owned(),
            name: "ProtonVPN".to_owned(),
            iface: "nwg1".to_owned(),
            endpoint: "203.0.113.10:51820".to_owned(),
            address_v4: PROTON_TUNNEL_IPV4.to_owned(),
            local_public_key: acct.public_key.clone(),
            peer_public_key: p9_repeated_key_b64(0x21),
            is_warp: false,
            is_proton: true,
            running: true,
            protected: false,
            protect_reason: String::new(),
        }),
    );
    assert_eq!(st, WatchState::Degraded);
    assert_eq!(sw, 0);
    assert_eq!(hist.len(), 1);
    assert!(!hist[0].ok);
    assert_eq!(
        hist[0].error,
        "в списке ProtonVPN нет другого подходящего сервера"
    );
    assert_eq!(hist[0].old_endpoint, "203.0.113.10:51820");
    assert_eq!(hist[0].new_endpoint, "");

    // 9. Полный цикл событийного оркестратора: Connected -> Failed (ровно 1 замена без rename) ->
    //    повторный Failed (без 2-й замены) -> Recovered на неверном провайдере (игнор) ->
    //    Recovered на Proton (Ok + простой) -> TunnelDeleted (очистка owned и подписок).
    let mut store = P9MemStore::default();
    store
        .update(|d| {
            d.proton = Some(acct.clone());
            d.owned = vec!["pv-1".to_owned()];
            d.config.profile_mode = ProfileMode::Single;
            d.config.active_profile_id = "pp-1".to_owned();
            d.config.auto_rename = true;
            d.config.profiles = vec![Profile {
                id: "pp-1".to_owned(),
                name: "ProtonVPN".to_owned(),
                enabled: true,
                target_mode: TargetMode::Native,
                target_id: "pv-1".to_owned(),
                provider: ProviderKind::Proton,
                filters: Filters {
                    allowed_countries: vec!["NL".to_owned(), "JP".to_owned(), "US".to_owned()],
                    ..Filters::default()
                },
            }];
        })
        .expect("seed orch");

    let mut tunnels = P9FakeTunnels::default();
    tunnels.add(TunnelRef {
        mode: TargetMode::Native,
        id: "pv-1".to_owned(),
        name: "ProtonVPN".to_owned(),
        iface: "nwg1".to_owned(),
        endpoint: "203.0.113.10:51820".to_owned(),
        address_v4: PROTON_TUNNEL_IPV4.to_owned(),
        local_public_key: acct.public_key.clone(),
        peer_public_key: p9_repeated_key_b64(0x21),
        is_warp: false,
        is_proton: true,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    let mut scanner = P9NoopScanner;
    let mut runtime = P9FakeRuntime::default();
    let mut orch = AutopilotOrchestrator::from_data(store.data());

    let rep_conn = orch
        .handle_event(
            &CoreEvent::Connected {
                at_unix: P9_NOW_UNIX,
            },
            &mut store,
            &mut tunnels,
            &mut scanner,
            &mut runtime,
        )
        .expect("connected");
    assert_eq!(
        rep_conn.subscriptions_synced,
        Some(BTreeSet::from(["pv-1".to_owned()]))
    );

    let rep_fail1 = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "pv-1".to_owned(),
                reason: "loss_100".to_owned(),
                at_unix: P9_NOW_UNIX + 10,
            }),
            &mut store,
            &mut tunnels,
            &mut scanner,
            &mut runtime,
        )
        .expect("fail 1");
    assert!(rep_fail1.reactions[0].swapped);
    assert_eq!(tunnels.swaps.len(), 1);
    assert_eq!(tunnels.swaps[0].2, "203.0.113.20:51820");
    assert_eq!(
        tunnels.swaps[0].3.peer_public_key.as_deref(),
        Some(p9_repeated_key_b64(0x22).as_str())
    );
    assert!(tunnels.renames.is_empty());
    assert!(store.data().pending_ops.is_empty());
    assert!(!orch.watch_statuses()["pp-1"].awaiting_next_event);

    // Повторный Failed до Recovered по контракту `MODULES.md` §9 (`tunnel.check`)
    // выполняет одну новую замену без блокировки до `recovered` (исключая текущий endpoint).
    let rep_fail2 = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "pv-1".to_owned(),
                reason: "loss_100_repeat".to_owned(),
                at_unix: P9_NOW_UNIX + 20,
            }),
            &mut store,
            &mut tunnels,
            &mut scanner,
            &mut runtime,
        )
        .expect("fail 2");
    assert!(rep_fail2.reactions[0].swapped);
    assert_eq!(tunnels.swaps.len(), 2);
    assert_eq!(tunnels.swaps[1].2, "203.0.113.10:51820");

    // Recovered при несовпадении провайдера (is_proton=false) игнорируется и не засчитывает checks_ok.
    tunnels
        .tunnels
        .get_mut(&(TargetMode::Native, "pv-1".to_owned()))
        .unwrap()
        .is_proton = false;
    let rep_wrong_rec = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Recovered {
                tunnel_id: "pv-1".to_owned(),
                at_unix: P9_NOW_UNIX + 30,
                latency_ms: 15,
            }),
            &mut store,
            &mut tunnels,
            &mut scanner,
            &mut runtime,
        )
        .expect("wrong provider recovered");
    assert_eq!(rep_wrong_rec.reactions[0].watch_status.state, WatchState::Ok);
    assert_eq!(orch.stats()["pp-1"].checks_ok, 0);

    // Возвращаем is_proton=true -> подлинный Recovered переводит профиль в Ok и учитывает простой.
    tunnels
        .tunnels
        .get_mut(&(TargetMode::Native, "pv-1".to_owned()))
        .unwrap()
        .is_proton = true;
    let rep_rec = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Recovered {
                tunnel_id: "pv-1".to_owned(),
                at_unix: P9_NOW_UNIX + 50,
                latency_ms: 24,
            }),
            &mut store,
            &mut tunnels,
            &mut scanner,
            &mut runtime,
        )
        .expect("valid recovered");
    assert_eq!(rep_rec.reactions[0].watch_status.state, WatchState::Ok);
    assert!(!rep_rec.reactions[0].watch_status.awaiting_next_event);
    assert_eq!(orch.stats()["pp-1"].checks_ok, 1);
    assert_eq!(orch.stats()["pp-1"].downtime_secs_total, 40);

    // TunnelDeleted очищает owned, обновляет статус в TargetMissing и снимает подписку PingCheck.
    let rep_del = orch
        .handle_event(
            &CoreEvent::TunnelDeleted {
                tunnel_id: "pv-1".to_owned(),
                at_unix: P9_NOW_UNIX + 60,
            },
            &mut store,
            &mut tunnels,
            &mut scanner,
            &mut runtime,
        )
        .expect("tunnel deleted");
    assert!(!store.data().is_owned("pv-1"));
    assert_eq!(rep_del.subscriptions_synced, Some(BTreeSet::new()));
    assert_eq!(orch.watch_statuses()["pp-1"].state, WatchState::TargetMissing);
    assert_eq!(
        runtime.reported_owned.first(),
        Some(&BTreeSet::from(["pv-1".to_owned()]))
    );
    assert_eq!(runtime.reported_owned.last(), Some(&BTreeSet::new()));
    assert_eq!(
        runtime.synced_subs.first(),
        Some(&BTreeSet::from(["pv-1".to_owned()]))
    );
    assert_eq!(runtime.synced_subs.last(), Some(&BTreeSet::new()));
    assert!(
        runtime
            .events
            .iter()
            .any(|ev| matches!(ev, ModuleEvent::SwapRecorded(_)))
    );
    p9_assert_no_secret_leak(
        "CoreRuntime ModuleEvents",
        &format!("{:?}", runtime.events),
        &[&acct.secrets.private_key, P9_SYNTH_ACCESS, P9_SYNTH_REFRESH],
    );
}

// C11: Лимит истории (`MAX_HISTORY = 50`) и `sync_profile_target_name`.
#[test]
fn parity9_proton_c11_history_cap_and_sync_profile_target_name() {
    let mut data = ModuleData::default();
    data.config.profile_mode = ProfileMode::Multi;
    data.config.profiles = vec![
        Profile {
            id: "p1".to_owned(),
            name: "WARP HEL".to_owned(),
            enabled: true,
            target_mode: TargetMode::Kernel,
            target_id: "t1".to_owned(),
            filters: Filters::default(),
            provider: ProviderKind::Warp,
        },
        Profile {
            id: "p2".to_owned(),
            name: String::new(),
            enabled: false,
            target_mode: TargetMode::Kernel,
            target_id: "t2".to_owned(),
            filters: Filters::default(),
            provider: ProviderKind::Warp,
        },
        Profile {
            id: "p3".to_owned(),
            name: "WARP HEL".to_owned(),
            enabled: true,
            target_mode: TargetMode::Native,
            target_id: "t1".to_owned(),
            filters: Filters::default(),
            provider: ProviderKind::Warp,
        },
    ];

    for i in 1..=55 {
        data.append_history(SwapEvent {
            at_unix: P9_NOW_UNIX + i,
            profile_id: "p1".to_owned(),
            profile_name: "WARP HEL".to_owned(),
            target_mode: TargetMode::Kernel,
            target_id: "t1".to_owned(),
            reason: "down".to_owned(),
            old_endpoint: "203.0.113.1:51820".to_owned(),
            new_endpoint: format!("203.0.113.{i}:51820"),
            colo: String::new(),
            loc: "NL".to_owned(),
            ping_ms: 15,
            ok: true,
            error: String::new(),
        });
    }
    assert_eq!(MAX_HISTORY, 50);
    assert_eq!(data.history.len(), 50);
    assert_eq!(data.history[0].new_endpoint, "203.0.113.55:51820");
    assert_eq!(data.history[49].new_endpoint, "203.0.113.6:51820");

    assert!(!data.sync_profile_target_name(TargetMode::Kernel, "t2", "", "Renamed"));
    assert!(!data.sync_profile_target_name(TargetMode::Kernel, "t1", "WARP HEL", ""));
    assert!(!data.sync_profile_target_name(TargetMode::Kernel, "t1", "WARP HEL", "WARP HEL"));
    assert!(data.sync_profile_target_name(TargetMode::Kernel, "t1", "WARP HEL", "WARP AMS"));
    assert_eq!(data.config.profiles[0].name, "WARP AMS");
    assert_eq!(data.config.profiles[1].name, "");
    assert_eq!(data.config.profiles[2].name, "WARP HEL");
}

// C12: Жизненный цикл аккаунта Proton, 3.0 гарды (согласие, пустая сессия, refresh без стороннего fallback,
// межпровайдерная изоляция ключей, OwnedPutGuard, строгая схема v1 -> код выхода 78).
#[test]
fn parity9_proton_c12_account_lifecycle_and_30_safeguards() {
    let mut store = P9MemStore::default();
    let mut api = P9FakeProtonApi::default();
    let mut tunnels = P9FakeTunnels::default();

    // 1. Официальный гостевой поток ProtonVPN не требует стороннего согласия acceptThirdParty,
    //    но отклоняет некорректное имя сетевого интерфейса (400 invalid_input) без вызова API.
    let before_sessions = api.sessions;
    let bad_if_err = store
        .try_update(|d| {
            ProtonService::connect(
                d,
                &mut api,
                &tunnels,
                &ProtonConnectRequest {
                    ifname: "bad/if".to_owned(),
                    dns: vec!["1.1.1.1".to_owned()],
                },
                p9_seed_a(),
                P9_NOW_UNIX,
            )
        })
        .expect_err("invalid interface rejected");
    assert_eq!(bad_if_err.code(), "freevpn.invalid_input");
    assert_eq!(bad_if_err.http_status(), 400);
    assert_eq!(api.sessions - before_sessions, 0);
    assert_eq!(api.sessions, 0);

    // 2. connect обращается к официальному API и отклоняет пустую гостевую сессию.
    let before_sessions = api.sessions;
    api.empty_session = true;
    let empty_sess_err = store
        .try_update(|d| {
            ProtonService::connect(
                d,
                &mut api,
                &tunnels,
                &ProtonConnectRequest::default(),
                p9_seed_a(),
                P9_NOW_UNIX,
            )
        })
        .expect_err("empty guest session");
    assert_eq!(empty_sess_err.code(), "freevpn.upstream_error");
    assert!(store.data().proton.is_none());
    assert_eq!(api.sessions - before_sessions, 1);
    assert_eq!(api.sessions, 1);
    api.empty_session = false;

    // 3. Успешный connect (+1 к api.sessions -> всего 2) + refresh при 401:
    //    однократный /auth/v4/refresh; при отказе refresh 3.0 НЕ обращается скрытно
    //    к стороннему fetch_guest_session (+0 к api.sessions) и сохраняет прежние данные.
    let before_sessions = api.sessions;
    let connected = store
        .try_update(|d| {
            ProtonService::connect(
                d,
                &mut api,
                &tunnels,
                &ProtonConnectRequest::default(),
                p9_seed_a(),
                P9_NOW_UNIX,
            )
        })
        .expect("connect ok");
    assert!(connected.has_session);
    assert_eq!(api.sessions - before_sessions, 1);
    assert_eq!(api.sessions, 2);
    assert_eq!(
        store.data().proton.as_ref().unwrap().secrets.access_token,
        format!("{P9_SYNTH_ACCESS}-2")
    );

    let before_sessions = api.sessions;
    let before_refreshes = api.refreshes;
    api.fail_cert_401 = 1;
    api.fail_refresh = true;
    let ref_fail = store
        .try_update(|d| ProtonService::refresh(d, &mut api, P9_NOW_UNIX + 10))
        .expect_err("refresh fail must not call third-party session");
    assert_eq!(ref_fail.code(), "freevpn.upstream_error");
    assert_eq!(api.sessions - before_sessions, 0);
    assert_eq!(api.sessions, 2);
    assert_eq!(api.refreshes - before_refreshes, 1);
    assert_eq!(api.refreshes, 1);
    assert_eq!(
        store.data().proton.as_ref().unwrap().secrets.access_token,
        format!("{P9_SYNTH_ACCESS}-2")
    );

    // Ошибка записи хранилища при успешном refresh откатывает память (B57), сторонний сервис не вызывается.
    let before_sessions = api.sessions;
    let before_refreshes = api.refreshes;
    api.fail_refresh = false;
    api.fail_cert_401 = 1;
    store.fail_next = Some("ro fs".to_owned());
    let storage_err = store
        .try_update(|d| ProtonService::refresh(d, &mut api, P9_NOW_UNIX + 20))
        .expect_err("storage rollback");
    assert_eq!(storage_err.http_status(), 500);
    assert_eq!(api.sessions - before_sessions, 0);
    assert_eq!(api.sessions, 2);
    assert_eq!(api.refreshes - before_refreshes, 1);
    assert_eq!(api.refreshes, 2);
    assert_eq!(
        store.data().proton.as_ref().unwrap().secrets.access_token,
        format!("{P9_SYNTH_ACCESS}-2")
    );

    // 4. import отклоняет 0 и 65 конфигов, дедуплицирует endpoints и отклоняет коллизию ключа с WARP.
    assert_eq!(
        store
            .try_update(|d| {
                ProtonService::import(
                    d,
                    &tunnels,
                    &ProtonImportRequest { confs: Vec::new() },
                    P9_NOW_UNIX,
                )
            })
            .expect_err("0 confs")
            .code(),
        "freevpn.invalid_input"
    );
    assert_eq!(
        store
            .try_update(|d| {
                ProtonService::import(
                    d,
                    &tunnels,
                    &ProtonImportRequest {
                        confs: vec![String::new(); PROTON_MAX_CONFS + 1],
                    },
                    P9_NOW_UNIX,
                )
            })
            .expect_err("65 confs")
            .code(),
        "freevpn.invalid_input"
    );

    let warp_priv = p9_repeated_key_b64(0x77);
    let warp_pub = public_key_of(&warp_priv).expect("warp pub");
    store
        .update(|d| {
            d.account = Some(WarpAccount {
                id: "warp-1".to_owned(),
                token: String::new(),
                private_key: warp_priv.clone(),
                public_key: warp_pub.clone(),
                peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
                address_v4: "172.16.0.2".to_owned(),
                address_v6: String::new(),
                client_id: String::new(),
                account_type: "free".to_owned(),
                warp_plus: false,
                license_unverified: false,
                has_token: false,
                imported: true,
                license: String::new(),
                created_at_unix: P9_NOW_UNIX,
                token_origin: TokenOrigin::Unknown,
                api_route: None,
            });
        })
        .expect("seed warp");
    let colliding_conf = format!(
        "[Interface]\nPrivateKey = {warp_priv}\n[Peer]\n# NL-FREE#1\nPublicKey = {}\nEndpoint = 203.0.113.10:51820\n",
        p9_repeated_key_b64(0x21)
    );
    let collision_err = store
        .try_update(|d| {
            ProtonService::import(
                d,
                &tunnels,
                &ProtonImportRequest {
                    confs: vec![colliding_conf],
                },
                P9_NOW_UNIX,
            )
        })
        .expect_err("cross-provider collision");
    assert_eq!(collision_err.code(), "freevpn.key_in_use");

    // 5. delete при занятом ключе -> 409 key_in_use; при свободном -> удаляет; повторный delete идемпотентен.
    tunnels.add(TunnelRef {
        mode: TargetMode::Native,
        id: "pv-live".to_owned(),
        name: "ProtonLive".to_owned(),
        iface: "nwg1".to_owned(),
        endpoint: "203.0.113.10:51820".to_owned(),
        address_v4: PROTON_TUNNEL_IPV4.to_owned(),
        local_public_key: connected.public_key.clone(),
        peer_public_key: p9_repeated_key_b64(0x21),
        is_warp: false,
        is_proton: true,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    assert_eq!(
        store
            .try_update(|d| ProtonService::delete(d, &tunnels))
            .expect_err("key in use")
            .code(),
        "freevpn.key_in_use"
    );
    tunnels.tunnels.clear();
    store
        .try_update(|d| ProtonService::delete(d, &tunnels))
        .expect("delete ok");
    assert!(store.data().proton.is_none());
    store
        .try_update(|d| ProtonService::delete(d, &tunnels))
        .expect("idempotent empty delete");

    // 6. OwnedPutGuard блокирует чужой и остановленный (require_running=true) туннель на границе PUT.
    tunnels.add(TunnelRef {
        mode: TargetMode::Native,
        id: "pv-stopped".to_owned(),
        name: "Stopped".to_owned(),
        iface: "nwg2".to_owned(),
        endpoint: "203.0.113.10:51820".to_owned(),
        address_v4: PROTON_TUNNEL_IPV4.to_owned(),
        local_public_key: connected.public_key,
        peer_public_key: p9_repeated_key_b64(0x21),
        is_warp: false,
        is_proton: true,
        running: false,
        protected: false,
        protect_reason: String::new(),
    });
    let owned = vec!["pv-stopped".to_owned()];
    {
        let mut guard = OwnedPutGuard::new(&mut tunnels, &owned, true);
        let err_stopped = guard
            .swap_endpoint(
                TargetMode::Native,
                "pv-stopped",
                "203.0.113.20:51820",
                &SwapOptions {
                    protocol: None,
                    awg: None,
                    peer_public_key: Some(p9_repeated_key_b64(0x22)),
                },
            )
            .expect_err("stopped blocked");
        assert_eq!(err_stopped.code(), "freevpn.conflict");

        let err_foreign = guard
            .swap_endpoint(
                TargetMode::Native,
                "foreign-id",
                "203.0.113.20:51820",
                &SwapOptions {
                    protocol: None,
                    awg: None,
                    peer_public_key: None,
                },
            )
            .expect_err("foreign blocked");
        assert_eq!(err_foreign.code(), "freevpn.not_owned");
    }
    assert!(tunnels.swaps.is_empty());

    // 7. Строгий кодек AWGM_DATA_FILE (без карантина): неизвестное поле и чужая schemaVersion -> exit_code 78.
    let bad_field = br#"{"schemaVersion":1,"unknownField":true}"#;
    let err_field = decode_module_data(bad_field).expect_err("unknown field");
    assert!(matches!(err_field, StoreLoadError::CorruptJson { .. }));
    assert_eq!(err_field.exit_code(), exit_code::CONFIG_ERROR);

    let bad_schema = br#"{"schemaVersion":99}"#;
    let err_schema = decode_module_data(bad_schema).expect_err("bad schema");
    assert!(matches!(
        err_schema,
        StoreLoadError::UnsupportedSchema {
            found: 99,
            expected: DATA_SCHEMA_VERSION
        }
    ));
    assert_eq!(err_schema.exit_code(), exit_code::CONFIG_ERROR);

    // 8. Автономный движок не паникует и не мутирует на пустой конфигурации.
    let eng = AutopilotEngine::from_data(store.data());
    assert!(eng.subscriptions().is_empty());
}

// C13: Оркестратор `execute_manual_proton_swap`: привязка профиля после успеха, контроль владения,
// отсутствие скрытого включения, отказы записи на всех фазах и краш-безопасное восстановление.
#[test]
fn parity9_proton_c13_manual_proton_swap_autopilot_recovery_and_failed_writes() {
    let acct = p9_make_account(ProtonSource::Custom);
    let mut store = P9MemStore::default();
    store
        .update(|d| {
            d.proton = Some(acct.clone());
            d.config.profile_mode = ProfileMode::Multi;
            d.config.awg = AwgParams {
                signature_profile: "none".to_owned(),
                jc: 4,
                jmin: 40,
                jmax: 70,
                ..AwgParams::default()
            };
            d.owned = vec![
                "pv-run".to_owned(),
                "pv-stop".to_owned(),
                "pv-prot".to_owned(),
                "pv-rec".to_owned(),
            ];
        })
        .expect("seed c13");

    let mut tunnels = P9FakeTunnels::default();
    let mk_tun = |mode: TargetMode, id: &str, ep: &str, pk: u8, running: bool, protected: bool| {
        TunnelRef {
            mode,
            id: id.to_owned(),
            name: format!("Proton-{id}"),
            iface: format!("nwg-{id}"),
            endpoint: ep.to_owned(),
            address_v4: PROTON_TUNNEL_IPV4.to_owned(),
            local_public_key: acct.public_key.clone(),
            peer_public_key: p9_repeated_key_b64(pk),
            is_warp: false,
            is_proton: true,
            running,
            protected,
            protect_reason: if protected {
                "external".to_owned()
            } else {
                String::new()
            },
        }
    };
    tunnels.add(mk_tun(
        TargetMode::Native,
        "pv-run",
        "203.0.113.10:51820",
        0x21,
        true,
        false,
    ));
    tunnels.add(mk_tun(
        TargetMode::Kernel,
        "pv-stop",
        "203.0.113.10:51820",
        0x21,
        false,
        false,
    ));
    tunnels.add(mk_tun(
        TargetMode::Native,
        "pv-prot",
        "203.0.113.10:51820",
        0x21,
        true,
        true,
    ));
    tunnels.add(mk_tun(
        TargetMode::Native,
        "pv-foreign",
        "203.0.113.10:51820",
        0x21,
        true,
        false,
    ));
    tunnels.add(mk_tun(
        TargetMode::Native,
        "pv-rec",
        "203.0.113.10:51820",
        0x21,
        true,
        false,
    ));

    let mut runtime = P9FakeRuntime::default();
    let mut orch = AutopilotOrchestrator::from_data(store.data());

    // 1. enable_autopilot=false: меняет сервер, но НЕ создаёт профиль и НЕ подписывает PingCheck (no hidden enable).
    let res_no_auto = orch
        .execute_manual_proton_swap(
            &mut store,
            &mut tunnels,
            &mut runtime,
            &ProtonApplyRequest {
                action: "swap".to_owned(),
                mode: TargetMode::Native,
                target_id: "pv-run".to_owned(),
                name: String::new(),
                endpoint: "203.0.113.20:51820".to_owned(),
                protocol: String::new(),
                awg: None,
                enable_autopilot: false,
                filters: None,
            },
            P9_NOW_UNIX,
        )
        .expect("manual swap without autopilot");
    assert_eq!(res_no_auto.endpoint, "203.0.113.20:51820");
    assert_eq!(res_no_auto.profile_id, "");
    assert!(store.data().config.profiles.is_empty());
    assert!(orch.subscriptions().is_empty());
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(tunnels.swaps.len(), 1);
    assert_eq!(
        tunnels.swaps[0].3.peer_public_key.as_deref(),
        Some(p9_repeated_key_b64(0x22).as_str())
    );

    // 2. enable_autopilot=true на работающем owned Proton-туннеле: привязывает профиль и подписывает PingCheck.
    let res_with_auto = orch
        .execute_manual_proton_swap(
            &mut store,
            &mut tunnels,
            &mut runtime,
            &ProtonApplyRequest {
                action: "swap".to_owned(),
                mode: TargetMode::Native,
                target_id: "pv-run".to_owned(),
                name: String::new(),
                endpoint: "203.0.113.30:51820".to_owned(),
                protocol: String::new(),
                awg: None,
                enable_autopilot: true,
                filters: Some(Filters {
                    exclude_colos: vec!["DME".to_owned()],
                    allowed_countries: vec!["us".to_owned(), "nl".to_owned()],
                    ..Filters::default()
                }),
            },
            P9_NOW_UNIX + 10,
        )
        .expect("manual swap with autopilot");
    assert!(!res_with_auto.profile_id.is_empty());
    assert!(store.data().pending_ops.is_empty());
    let prof_run = store
        .data()
        .config
        .profiles
        .iter()
        .find(|p| p.id == res_with_auto.profile_id)
        .expect("attached proton profile");
    assert_eq!(prof_run.provider, ProviderKind::Proton);
    assert!(prof_run.filters.exclude_colos.is_empty());
    assert_eq!(prof_run.filters.allowed_countries, ["US", "NL"]);
    assert!(orch.subscriptions().contains("pv-run"));
    assert_eq!(
        orch.watch_statuses()[&res_with_auto.profile_id].endpoint,
        "203.0.113.30:51820"
    );
    assert!(
        runtime
            .events
            .contains(&ModuleEvent::StateInvalidated { reason: "manual_swap" })
    );
    assert!(
        runtime
            .events
            .contains(&ModuleEvent::StateInvalidated { reason: "config_saved" })
    );

    // 3. Остановленный owned Proton-туннель с enable_autopilot=true + wg: профиль привязывается с Protocol::Wg,
    //    но сам туннель остаётся выключенным и НЕ подписывается на PingCheck (no hidden enable).
    let res_stopped = orch
        .execute_manual_proton_swap(
            &mut store,
            &mut tunnels,
            &mut runtime,
            &ProtonApplyRequest {
                action: "swap".to_owned(),
                mode: TargetMode::Kernel,
                target_id: "pv-stop".to_owned(),
                name: String::new(),
                endpoint: "203.0.113.20:51820".to_owned(),
                protocol: "wg".to_owned(),
                awg: None,
                enable_autopilot: true,
                filters: Some(Filters {
                    protocol: Protocol::Awg,
                    exclude_colos: vec!["LED".to_owned()],
                    allowed_countries: vec!["jp".to_owned()],
                    ..Filters::default()
                }),
            },
            P9_NOW_UNIX + 10, // совпадающий timestamp проверяет генерацию уникального profile_id без коллизий
        )
        .expect("manual swap stopped tunnel");
    assert!(!res_stopped.profile_id.is_empty());
    assert_ne!(res_stopped.profile_id, res_with_auto.profile_id);
    assert!(
        !tunnels
            .tunnels
            .get(&(TargetMode::Kernel, "pv-stop".to_owned()))
            .unwrap()
            .running
    );
    let prof_stop = store
        .data()
        .config
        .profiles
        .iter()
        .find(|p| p.id == res_stopped.profile_id)
        .expect("stopped proton profile");
    assert_eq!(prof_stop.filters.protocol, Protocol::Wg);
    assert!(prof_stop.filters.exclude_colos.is_empty());
    assert_eq!(
        orch.watch_statuses()[&res_stopped.profile_id].state,
        WatchState::TargetStopped
    );
    assert!(!orch.subscriptions().contains("pv-stop"));
    assert!(orch.subscriptions().contains("pv-run"));

    // 4. Чужой (!owned) и защищённый (protected) туннели отклоняются без swap и без привязки профиля.
    let swaps_before = tunnels.swaps.len();
    let profiles_before = store.data().config.profiles.len();
    for bad_id in ["pv-foreign", "pv-prot"] {
        let err = orch
            .execute_manual_proton_swap(
                &mut store,
                &mut tunnels,
                &mut runtime,
                &ProtonApplyRequest {
                    action: "swap".to_owned(),
                    mode: TargetMode::Native,
                    target_id: bad_id.to_owned(),
                    name: String::new(),
                    endpoint: "203.0.113.20:51820".to_owned(),
                    protocol: String::new(),
                    awg: None,
                    enable_autopilot: true,
                    filters: None,
                },
                P9_NOW_UNIX + 20,
            )
            .expect_err(bad_id);
        assert_eq!(err.code(), "freevpn.not_owned");
    }
    assert_eq!(tunnels.swaps.len(), swaps_before);
    assert_eq!(store.data().config.profiles.len(), profiles_before);

    // 5. Отказ записи Phase 1 (record_pending): PUT не выполняется, pending_ops и профили не меняются.
    store.fail_next = Some("disk full phase1".to_owned());
    let err_p1 = orch
        .execute_manual_proton_swap(
            &mut store,
            &mut tunnels,
            &mut runtime,
            &ProtonApplyRequest {
                action: "swap".to_owned(),
                mode: TargetMode::Native,
                target_id: "pv-rec".to_owned(),
                name: String::new(),
                endpoint: "203.0.113.20:51820".to_owned(),
                protocol: String::new(),
                awg: None,
                enable_autopilot: true,
                filters: None,
            },
            P9_NOW_UNIX + 30,
        )
        .expect_err("phase1 disk fail");
    assert_eq!(err_p1.http_status(), 500);
    assert_eq!(tunnels.swaps.len(), swaps_before);
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(store.data().config.profiles.len(), profiles_before);

    // 6. Отказ записи Phase 3 (финальный коммит после успешного PUT):
    //    остаётся durable pending_ops, профиль НЕ привязывается, затем recover_pending
    //    подтверждает AppliedOnRouter без повторного PUT.
    store.save_attempts = 0;
    store.fail_on_save_index = Some((2, "disk full phase3".to_owned()));
    let err_p3 = orch
        .execute_manual_proton_swap(
            &mut store,
            &mut tunnels,
            &mut runtime,
            &ProtonApplyRequest {
                action: "swap".to_owned(),
                mode: TargetMode::Native,
                target_id: "pv-rec".to_owned(),
                name: String::new(),
                endpoint: "203.0.113.20:51820".to_owned(),
                protocol: String::new(),
                awg: None,
                enable_autopilot: true,
                filters: None,
            },
            P9_NOW_UNIX + 40,
        )
        .expect_err("phase3 commit fail");
    assert_eq!(err_p3.http_status(), 500);
    assert_eq!(tunnels.swaps.len(), swaps_before + 1);
    assert_eq!(store.data().pending_ops.len(), 1);
    assert!(orch.engine().has_pending_for(TargetMode::Native, "pv-rec"));
    assert_eq!(store.data().config.profiles.len(), profiles_before);

    let swaps_before_rec = tunnels.swaps.len();
    let rec_rep = orch
        .recover_pending(&mut store, &tunnels, &mut runtime)
        .expect("recover phase3 pending");
    assert_eq!(tunnels.swaps.len(), swaps_before_rec);
    assert_eq!(rec_rep.recovered.len(), 1);
    assert_eq!(
        rec_rep.recovered[0].outcome,
        PendingOpOutcome::AppliedOnRouter {
            endpoint: "203.0.113.20:51820".to_owned()
        }
    );
    assert!(store.data().pending_ops.is_empty());
    assert!(!orch.engine().has_pending_for(TargetMode::Native, "pv-rec"));

    // 7. Отказ записи Phase 4 (сохранение профиля автопилота после уже подтверждённой смены сервера):
    //    смена сервера сохраняется успешно (B40), profile_id пуст, pending_ops пуст, конфиг откатывается.
    store.save_attempts = 0;
    store.fail_on_save_index = Some((3, "disk full phase4".to_owned()));
    let res_p4 = orch
        .execute_manual_proton_swap(
            &mut store,
            &mut tunnels,
            &mut runtime,
            &ProtonApplyRequest {
                action: "swap".to_owned(),
                mode: TargetMode::Native,
                target_id: "pv-rec".to_owned(),
                name: String::new(),
                endpoint: "203.0.113.30:51820".to_owned(),
                protocol: String::new(),
                awg: None,
                enable_autopilot: true,
                filters: None,
            },
            P9_NOW_UNIX + 50,
        )
        .expect("phase4 attach fail must keep committed swap");
    assert_eq!(res_p4.endpoint, "203.0.113.30:51820");
    assert_eq!(res_p4.profile_id, "");
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(store.data().config.profiles.len(), profiles_before);
    assert!(!orch.subscriptions().contains("pv-rec"));

    // 8. Неопределённый TunnelsUnavailable при swap_endpoint с enable_autopilot=true:
    //    профиль НЕ привязывается, pending_ops остаётся на диске, recover_pending сверяет endpoint + peer_public_key.
    tunnels.swap_unavailable = Some("504 timeout".to_owned());
    tunnels.apply_on_unavailable = true;
    let err_amb = orch
        .execute_manual_proton_swap(
            &mut store,
            &mut tunnels,
            &mut runtime,
            &ProtonApplyRequest {
                action: "swap".to_owned(),
                mode: TargetMode::Native,
                target_id: "pv-rec".to_owned(),
                name: String::new(),
                endpoint: "203.0.113.10:51820".to_owned(),
                protocol: String::new(),
                awg: None,
                enable_autopilot: true,
                filters: None,
            },
            P9_NOW_UNIX + 60,
        )
        .expect_err("ambiguous timeout");
    assert_eq!(err_amb.code(), "freevpn.tunnels_unavailable");
    assert_eq!(store.data().pending_ops.len(), 1);
    assert_eq!(store.data().config.profiles.len(), profiles_before);

    let rec_amb = orch
        .recover_pending(&mut store, &tunnels, &mut runtime)
        .expect("recover ambiguous");
    assert_eq!(rec_amb.recovered.len(), 1);
    assert_eq!(
        rec_amb.recovered[0].outcome,
        PendingOpOutcome::AppliedOnRouter {
            endpoint: "203.0.113.10:51820".to_owned()
        }
    );
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(store.data().config.profiles.len(), profiles_before);
}
