//! Детерминированные офлайн-тесты эффектов и ошибок исполняемой оркестрации
//! общего `PingCheck` и событий ядра (`connected`, `tunnel.changed`, `tunnel.deleted`):
//! B16, B37–B38, B41–B42, B46–B52, B60, B62, B66.

mod support;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use awgm_mod_freevpn::autopilot::{
    PingCheckEvent, TunnelCheckPayload, TunnelCheckState, WarpSwapScanner, WatchState,
};
use awgm_mod_freevpn::error::FreeVpnError;
use awgm_mod_freevpn::orchestrator::{
    ApplyConfigRequest, AutopilotOrchestrator, CoreEvent, CoreRuntime, ManualSwapContext,
    ModuleEvent, OwnedPutGuard, WanStatus,
};
use awgm_mod_freevpn::proton::{ProtonAccount, ProtonApplyRequest, ProtonSecrets, ProtonServer, ProtonSource};
use awgm_mod_freevpn::scanner::Hit;
use awgm_mod_freevpn::store::{PendingOpKind, PendingTunnelOp};
use awgm_mod_freevpn::warp::{
    ApplyRequest, AwgParams, Filters, FreeVpnConfig, ObfuscationSource, PendingOpOutcome, Profile,
    ProfileMode, ProviderKind, SwapOptions, TargetMode, TokenOrigin, TunnelAccount,
    TunnelDirectory, TunnelKeyRef, TunnelRef, WARP_PEER_PUBLIC_KEY, WarpAccount,
    keypair_from_secret_bytes,
};
use support::{MemoryDataBackend, TestStore};

fn make_warp_account(tag: u8) -> WarpAccount {
    let mut secret = [tag; 32];
    secret[0] = tag.wrapping_add(7);
    let (priv_k, pub_k) = keypair_from_secret_bytes(secret);
    WarpAccount {
        id: format!("acc-{tag}"),
        token: format!("tok-secret-orch-{tag}"),
        private_key: priv_k,
        public_key: pub_k,
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        address_v6: String::new(),
        client_id: "AQID".to_owned(),
        account_type: "free".to_owned(),
        warp_plus: false,
        license_unverified: false,
        has_token: true,
        imported: false,
        license: format!("lic-secret-orch-{tag}"),
        created_at_unix: 1_700_000_000,
        token_origin: TokenOrigin::Official,
        api_route: None,
    }
}

fn make_proton_account(tag: u8) -> ProtonAccount {
    let secrets = ProtonSecrets {
        seed: String::new(),
        private_key: format!("proton-priv-secret-{tag}"),
        uid: String::new(),
        access_token: format!("proton-access-secret-{tag}"),
        refresh_token: String::new(),
    };
    ProtonAccount {
        source: ProtonSource::Custom,
        public_key: format!("proton-pub-{tag}"),
        cert_expires_unix: 0,
        cert_refresh_unix: 0,
        servers: vec![
            ProtonServer {
                name: "NL-FREE#1".to_owned(),
                country: "NL".to_owned(),
                city: "Amsterdam".to_owned(),
                load: 20,
                endpoint: "203.0.113.10:51820".to_owned(),
                public_key: "peer-key-1".to_owned(),
                ping_ms: 15,
            },
            ProtonServer {
                name: "DE-FREE#2".to_owned(),
                country: "DE".to_owned(),
                city: "Frankfurt".to_owned(),
                load: 12,
                endpoint: "203.0.113.20:51820".to_owned(),
                public_key: "peer-key-2".to_owned(),
                ping_ms: 22,
            },
            ProtonServer {
                name: "JP-FREE#3".to_owned(),
                country: "JP".to_owned(),
                city: "Tokyo".to_owned(),
                load: 8,
                endpoint: "203.0.113.30:51820".to_owned(),
                public_key: "peer-key-3".to_owned(),
                ping_ms: 35,
            },
        ],
        servers_at_unix: 100,
        secrets,
    }
}

fn empty_swap_opts() -> SwapOptions {
    SwapOptions {
        protocol: None,
        awg: None,
        peer_public_key: None,
    }
}

fn warp_swap_req(mode: TargetMode, target_id: &str, endpoint: &str) -> ApplyRequest {
    ApplyRequest {
        action: "swap".to_owned(),
        endpoint: endpoint.to_owned(),
        colo: String::new(),
        mode,
        target_id: target_id.to_owned(),
        name: String::new(),
        address_v4: String::new(),
        protocol: String::new(),
        awg: None,
        enable_autopilot: false,
        filters: None,
        reuse_account: false,
    }
}

fn proton_swap_req(mode: TargetMode, target_id: &str, endpoint: &str) -> ProtonApplyRequest {
    ProtonApplyRequest {
        action: "swap".to_owned(),
        mode,
        target_id: target_id.to_owned(),
        name: String::new(),
        endpoint: endpoint.to_owned(),
        protocol: String::new(),
        awg: None,
        enable_autopilot: false,
        filters: None,
    }
}

fn warp_tunnel(id: &str, name: &str, iface: &str, ep: &str, pub_key: &str) -> TunnelRef {
    TunnelRef {
        mode: TargetMode::Kernel,
        id: id.to_owned(),
        name: name.to_owned(),
        iface: iface.to_owned(),
        endpoint: ep.to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: pub_key.to_owned(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    }
}

fn proton_tunnel(id: &str, name: &str, iface: &str, ep: &str, pub_key: &str) -> TunnelRef {
    TunnelRef {
        mode: TargetMode::Native,
        id: id.to_owned(),
        name: name.to_owned(),
        iface: iface.to_owned(),
        endpoint: ep.to_owned(),
        address_v4: "10.2.0.2".to_owned(),
        local_public_key: pub_key.to_owned(),
        peer_public_key: "peer-key-1".to_owned(),
        is_warp: false,
        is_proton: true,
        running: true,
        protected: false,
        protect_reason: String::new(),
    }
}

#[derive(Default)]
struct FakeDir {
    tunnels: BTreeMap<(TargetMode, String), TunnelRef>,
    /// Если задан, `list_tunnels` возвращает именно этот сырой список (для тестов дублирующихся/битых id).
    list_override: Option<Vec<TunnelRef>>,
    /// Если задан, `get_tunnel` возвращает этот ответ вместо реальной записи (для тестов несовпадения id/mode).
    get_override: Option<TunnelRef>,
    /// Защищает указанный туннель сразу после успешного `swap_endpoint` (для проверки `rename_tunnel`).
    protect_after_swap: Option<(TargetMode, String)>,
    swaps: Vec<(TargetMode, String, String, SwapOptions)>,
    renames: Vec<(TargetMode, String, String)>,
    creates: Vec<(TargetMode, String)>,
    list_calls: Cell<usize>,
    get_calls: Cell<usize>,
    list_error: Option<String>,
    get_unavailable_error: Option<String>,
    swap_unavailable_error: Option<String>,
    swap_definite_error: Option<String>,
    apply_on_ambiguous_swap: bool,
}

impl FakeDir {
    fn add(&mut self, tun: TunnelRef) {
        self.tunnels.insert((tun.mode, tun.id.clone()), tun);
    }

    fn get_mut(&mut self, mode: TargetMode, id: &str) -> &mut TunnelRef {
        self.tunnels
            .get_mut(&(mode, id.to_owned()))
            .expect("tunnel must exist in FakeDir")
    }
}

impl TunnelDirectory for FakeDir {
    fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
        self.list_calls.set(self.list_calls.get() + 1);
        if let Some(msg) = &self.list_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        if let Some(raw) = &self.list_override {
            return Ok(raw.clone());
        }
        Ok(self.tunnels.values().cloned().collect())
    }

    fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
        if let Some(msg) = &self.list_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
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
        self.get_calls.set(self.get_calls.get() + 1);
        if let Some(msg) = &self.get_unavailable_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        if let Some(override_tun) = &self.get_override {
            return Ok(override_tun.clone());
        }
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
        _conf: &str,
    ) -> Result<TunnelRef, FreeVpnError> {
        self.creates.push((mode, name.to_owned()));
        Err(FreeVpnError::InvalidInput("не используется".to_owned()))
    }

    fn swap_endpoint(
        &mut self,
        mode: TargetMode,
        id: &str,
        endpoint: &str,
        opts: &SwapOptions,
    ) -> Result<(), FreeVpnError> {
        if let Some(msg) = &self.swap_definite_error {
            return Err(FreeVpnError::InvalidInput(msg.clone()));
        }
        if let Some(msg) = &self.swap_unavailable_error {
            if self.apply_on_ambiguous_swap
                && let Some(t) = self.tunnels.get_mut(&(mode, id.to_owned()))
            {
                t.endpoint = endpoint.to_owned();
                if let Some(pk) = &opts.peer_public_key {
                    t.peer_public_key = pk.clone();
                }
            }
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        if let Some(t) = self.tunnels.get_mut(&(mode, id.to_owned())) {
            t.endpoint = endpoint.to_owned();
            if let Some(pk) = &opts.peer_public_key {
                t.peer_public_key = pk.clone();
            }
            if self.protect_after_swap.as_ref() == Some(&(mode, id.to_owned())) {
                t.protected = true;
                t.protect_reason = "защищён после swap".to_owned();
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

struct FakeScanner {
    available: bool,
    busy: bool,
    hits: Vec<Hit>,
    err: Option<String>,
    calls: Vec<(String, String)>,
}

impl Default for FakeScanner {
    fn default() -> Self {
        Self {
            available: true,
            busy: false,
            hits: Vec::new(),
            err: None,
            calls: Vec::new(),
        }
    }
}

impl WarpSwapScanner for FakeScanner {
    fn is_available(&self) -> bool {
        self.available
    }

    fn is_busy(&self) -> bool {
        self.busy
    }

    fn scan_for_swap(
        &mut self,
        account: &WarpAccount,
        _filters: &Filters,
        _base_awg: &AwgParams,
        _exclude_endpoint: &str,
        scan_iface: &str,
    ) -> Result<Vec<Hit>, FreeVpnError> {
        self.calls
            .push((account.public_key.clone(), scan_iface.to_owned()));
        if let Some(msg) = &self.err {
            return Err(FreeVpnError::Upstream(msg.clone()));
        }
        Ok(self.hits.clone())
    }
}

struct FakeRuntime {
    wan: WanStatus,
    wan_error: Option<String>,
    wan_calls: Cell<usize>,
    synced_subscriptions: Vec<BTreeSet<String>>,
    reported_owned: Vec<BTreeSet<String>>,
    published: Vec<ModuleEvent>,
}

impl Default for FakeRuntime {
    fn default() -> Self {
        Self {
            wan: WanStatus {
                up: true,
                default_iface: "eth2".to_owned(),
            },
            wan_error: None,
            wan_calls: Cell::new(0),
            synced_subscriptions: Vec::new(),
            reported_owned: Vec::new(),
            published: Vec::new(),
        }
    }
}

impl CoreRuntime for FakeRuntime {
    fn wan_status(&self) -> Result<WanStatus, FreeVpnError> {
        self.wan_calls.set(self.wan_calls.get() + 1);
        if let Some(msg) = &self.wan_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        Ok(self.wan.clone())
    }

    fn sync_pingcheck_subscriptions(
        &mut self,
        tunnel_ids: &BTreeSet<String>,
    ) -> Result<(), FreeVpnError> {
        self.synced_subscriptions.push(tunnel_ids.clone());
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
        self.published.push(event);
        Ok(())
    }
}

/// Записывает через `MemoryDataBackend`, проверяя fail на конкретной по счёту записи.
#[derive(Default)]
struct NthFailBackend {
    inner: MemoryDataBackend,
    fail_on_write_number: Option<usize>,
}

impl support::TestDataBackend for NthFailBackend {
    fn load_bytes(&self) -> std::io::Result<Option<Vec<u8>>> {
        self.inner.load_bytes()
    }

    fn save_bytes(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let next_write = self.inner.writes + 1;
        if self.fail_on_write_number == Some(next_write) {
            self.fail_on_write_number = None;
            return Err(std::io::Error::other("simulated disk full on Nth write"));
        }
        self.inner.save_bytes(bytes)
    }
}

// B49, B50, B60, B62, B66: connected-конвергенция, фильтрация подписок PingCheck,
// ровно одна попытка на событие отказа (без повторов), восстановление без записи на флеш
// и отсутствие секретов в опубликованных событиях.
#[test]
fn b49_b50_b60_b62_connected_and_single_attempt_per_failure_warp_and_proton() {
    let primary = make_warp_account(1);
    let own_ta = make_warp_account(2);
    let stale_ta = make_warp_account(3);
    let proton = make_proton_account(4);

    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    store
        .update(|d| {
            d.account = Some(primary.clone());
            d.proton = Some(proton.clone());
            d.owned = vec![
                "t-warp".to_owned(),
                "t-proton".to_owned(),
                "t-disabled".to_owned(),
                "t-deleted".to_owned(),
            ];
            d.tunnel_accounts = vec![
                TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-warp".to_owned(),
                    account: own_ta.clone(),
                },
                TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-deleted".to_owned(),
                    account: stale_ta.clone(),
                },
            ];
            d.config = FreeVpnConfig {
                profile_mode: ProfileMode::Multi,
                auto_rename: true,
                profiles: vec![
                    Profile {
                        id: "pw".to_owned(),
                        name: "WARP HEL".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Kernel,
                        target_id: "t-warp".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Warp,
                    },
                    Profile {
                        id: "pp".to_owned(),
                        name: "ProtonVPN".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Native,
                        target_id: "t-proton".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Proton,
                    },
                    Profile {
                        id: "p-disabled".to_owned(),
                        name: "WARP Off".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Kernel,
                        target_id: "t-disabled".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Warp,
                    },
                    Profile {
                        id: "p-foreign".to_owned(),
                        name: "Foreign".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Kernel,
                        target_id: "t-foreign".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Warp,
                    },
                    Profile {
                        id: "p-deleted".to_owned(),
                        name: "Deleted".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Kernel,
                        target_id: "t-deleted".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Warp,
                    },
                ],
                ..FreeVpnConfig::default()
            };
        })
        .expect("seed");

    let mut dir = FakeDir::default();
    dir.add(warp_tunnel(
        "t-warp",
        "WARP HEL",
        "awg0",
        "162.159.192.1:2408",
        &own_ta.public_key,
    ));
    dir.add(proton_tunnel(
        "t-proton",
        "ProtonVPN",
        "nwg2",
        "203.0.113.10:51820",
        &proton.public_key,
    ));
    let mut disabled = warp_tunnel(
        "t-disabled",
        "WARP Off",
        "awg1",
        "162.159.192.2:2408",
        "pub-disabled",
    );
    disabled.running = false;
    dir.add(disabled);
    dir.add(warp_tunnel(
        "t-foreign",
        "Foreign",
        "awg9",
        "162.159.192.9:2408",
        "pub-foreign",
    ));

    let mut scanner = FakeScanner {
        hits: vec![Hit {
            awg: None,
            endpoint: "162.159.193.10:2408".to_owned(),
            handshake_ms: 11,
            ping_ms: 19,
            colo: "FRA".to_owned(),
            loc: "DE".to_owned(),
            warp: "on".to_owned(),
            tg_ok: false,
        }],
        ..Default::default()
    };
    let mut runtime = FakeRuntime::default();
    let mut orch = AutopilotOrchestrator::from_data(store.data());

    // 1. Connected: свежее чтение, очистка устаревшей привязки t-deleted, отчёт owned и точные подписки PingCheck.
    let conn = orch
        .handle_event(
            &CoreEvent::Connected { at_unix: 1000 },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("connected");
    assert_eq!(dir.list_calls.get(), 1);
    assert_eq!(conn.pruned_tunnel_accounts, 1);
    assert!(!store.is_owned("t-deleted"));
    assert_eq!(store.data().tunnel_accounts.len(), 1);
    assert!(dir.swaps.is_empty());
    assert!(scanner.calls.is_empty());

    let expected_owned: BTreeSet<String> = ["t-warp", "t-proton", "t-disabled"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(runtime.reported_owned.last(), Some(&expected_owned));

    let expected_subs: BTreeSet<String> = ["t-warp", "t-proton"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(conn.subscriptions_synced.as_ref(), Some(&expected_subs));
    assert_eq!(runtime.synced_subscriptions.last(), Some(&expected_subs));
    assert_eq!(orch.subscriptions(), &expected_subs);
    assert_eq!(
        orch.watch_statuses().get("p-disabled").unwrap().state,
        WatchState::TargetStopped
    );
    assert_eq!(
        orch.watch_statuses().get("p-foreign").unwrap().state,
        WatchState::NotOwned
    );
    assert_eq!(
        orch.watch_statuses().get("p-deleted").unwrap().state,
        WatchState::TargetMissing
    );
    assert!(conn.published.contains(&ModuleEvent::StateInvalidated {
        reason: "connected"
    }));

    // 2. Один отказ PingCheck для WARP → ровно одна попытка замены + обновление имени + события.
    let fail_w1 = CoreEvent::PingCheck(PingCheckEvent::Failed {
        tunnel_id: "t-warp".to_owned(),
        reason: "ping_timeout".to_owned(),
        at_unix: 1100,
    });
    let rep_w1 = orch
        .handle_event(&fail_w1, &mut store, &mut dir, &mut scanner, &mut runtime)
        .expect("warp fail 1");
    assert_eq!(runtime.wan_calls.get(), 1);
    assert_eq!(scanner.calls.len(), 1);
    assert_eq!(scanner.calls[0].0, own_ta.public_key);
    assert_eq!(dir.swaps.len(), 1);
    assert_eq!(dir.swaps[0].1, "t-warp");
    assert_eq!(dir.swaps[0].2, "162.159.193.10:2408");
    assert_eq!(dir.renames.len(), 1);
    assert_eq!(dir.renames[0].2, "WARP FRA");
    assert!(rep_w1.reactions[0].swapped);
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(store.data().history.len(), 1);
    assert_eq!(store.data().config.profiles[0].name, "WARP FRA");
    assert!(
        rep_w1
            .published
            .iter()
            .any(|e| matches!(e, ModuleEvent::SwapRecorded(ev) if ev.ok && ev.new_endpoint == "162.159.193.10:2408"))
    );

    // Проверка B66: ни одно опубликованное событие и отчёт не содержат секретов.
    let debug_dump = format!("{rep_w1:?} {:?}", runtime.published);
    for secret in [
        primary.token.as_str(),
        primary.private_key.as_str(),
        primary.license.as_str(),
        own_ta.token.as_str(),
        own_ta.private_key.as_str(),
        proton.secrets.private_key.as_str(),
        proton.secrets.access_token.as_str(),
    ] {
        assert!(!debug_dump.contains(secret), "secret leaked into events");
    }

    // 3. Повторный отказ WARP до восстановления (`MODULES.md` §9 `tunnel.check`) →
    //    выполняет ровно 1 новую замену без блокировки до `recovered`.
    scanner.hits[0].endpoint = "162.159.193.11:2408".to_owned();
    let fail_w2 = CoreEvent::PingCheck(PingCheckEvent::Failed {
        tunnel_id: "t-warp".to_owned(),
        reason: "still_down".to_owned(),
        at_unix: 1120,
    });
    let rep_w2 = orch
        .handle_event(&fail_w2, &mut store, &mut dir, &mut scanner, &mut runtime)
        .expect("warp fail 2 swaps again");
    assert!(rep_w2.reactions[0].swapped);
    assert_eq!(rep_w2.reactions[0].watch_status.state, WatchState::Ok);
    assert!(!rep_w2.reactions[0].watch_status.awaiting_next_event);
    assert_eq!(scanner.calls.len(), 2);
    assert_eq!(dir.swaps.len(), 2);
    assert_eq!(dir.swaps[1].2, "162.159.193.11:2408");
    let writes_before = store.backend().writes;

    // 4. Восстановление WARP: обновляет память и простой, НЕ пишет флеш и НЕ переименовывает.
    let rec_w = CoreEvent::PingCheck(PingCheckEvent::Recovered {
        tunnel_id: "t-warp".to_owned(),
        at_unix: 1160,
        latency_ms: 18,
    });
    let rep_rec = orch
        .handle_event(&rec_w, &mut store, &mut dir, &mut scanner, &mut runtime)
        .expect("warp recovered");
    assert_eq!(rep_rec.reactions[0].watch_status.state, WatchState::Ok);
    assert!(!rep_rec.reactions[0].watch_status.awaiting_next_event);
    assert_eq!(store.backend().writes, writes_before);
    assert_eq!(dir.renames.len(), 1);
    assert_eq!(orch.stats().get("pw").unwrap().downtime_secs_total, 60);

    // 5. Отказ Proton → ровно 1 замена с новым endpoint и peer_public_key;
    //    повторный отказ до recovered тоже выполняет 1 замену на другой сервер (MODULES.md §9).
    let fail_p1 = CoreEvent::PingCheck(PingCheckEvent::Failed {
        tunnel_id: "t-proton".to_owned(),
        reason: "loss_100".to_owned(),
        at_unix: 1200,
    });
    let rep_p1 = orch
        .handle_event(&fail_p1, &mut store, &mut dir, &mut scanner, &mut runtime)
        .expect("proton fail 1");
    assert!(rep_p1.reactions[0].swapped);
    assert_eq!(scanner.calls.len(), 2); // Proton не запускает сканер WARP
    assert_eq!(dir.swaps.len(), 3);
    assert_eq!(dir.swaps[2].1, "t-proton");
    assert_eq!(dir.swaps[2].2, "203.0.113.20:51820");
    assert_eq!(dir.swaps[2].3.peer_public_key.as_deref(), Some("peer-key-2"));

    let fail_p2 = CoreEvent::PingCheck(PingCheckEvent::Failed {
        tunnel_id: "t-proton".to_owned(),
        reason: "loss_100_again".to_owned(),
        at_unix: 1210,
    });
    let rep_p2 = orch
        .handle_event(&fail_p2, &mut store, &mut dir, &mut scanner, &mut runtime)
        .expect("proton fail 2 swaps again");
    assert!(rep_p2.reactions[0].swapped);
    assert_eq!(dir.swaps.len(), 4);
    assert_eq!(dir.swaps[3].2, "203.0.113.10:51820");
    assert_eq!(dir.swaps[3].3.peer_public_key.as_deref(), Some("peer-key-1"));
}

// B41, B42, B51: отсутствие эффекта на чужие, выключенные, защищённые туннели и отключённые
// профили + принудительная проверка владения на границе PUT (`OwnedPutGuard`).
#[test]
fn b41_b42_b51_no_effect_on_unowned_disabled_protected_and_owned_put_guard() {
    let primary = make_warp_account(10);
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    store
        .update(|d| {
            // Аккаунт намеренно отсутствует для проверки, что чужой туннель всё равно NotOwned.
            d.account = None;
            d.owned = vec![
                "t-disabled".to_owned(),
                "t-protected".to_owned(),
                "t-prof-off".to_owned(),
            ];
            d.config = FreeVpnConfig {
                profile_mode: ProfileMode::Multi,
                profiles: vec![
                    Profile {
                        id: "p-foreign".to_owned(),
                        name: "Foreign".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Kernel,
                        target_id: "t-foreign".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Warp,
                    },
                    Profile {
                        id: "p-disabled".to_owned(),
                        name: "Disabled".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Kernel,
                        target_id: "t-disabled".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Warp,
                    },
                    Profile {
                        id: "p-protected".to_owned(),
                        name: "Protected".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Kernel,
                        target_id: "t-protected".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Warp,
                    },
                    Profile {
                        id: "p-off".to_owned(),
                        name: "ProfileOff".to_owned(),
                        enabled: false,
                        target_mode: TargetMode::Kernel,
                        target_id: "t-prof-off".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Warp,
                    },
                ],
                ..FreeVpnConfig::default()
            };
        })
        .expect("seed");

    let mut dir = FakeDir::default();
    dir.add(warp_tunnel(
        "t-foreign",
        "Foreign",
        "awg9",
        "162.159.192.9:2408",
        "pub-f",
    ));
    let mut t_dis = warp_tunnel(
        "t-disabled",
        "Disabled",
        "awg1",
        "162.159.192.1:2408",
        &primary.public_key,
    );
    t_dis.running = false;
    dir.add(t_dis);

    let mut t_prot = warp_tunnel(
        "t-protected",
        "Protected",
        "awg2",
        "162.159.192.2:2408",
        "pub-p",
    );
    t_prot.protected = true;
    t_prot.protect_reason = "защищён политикой".to_owned();
    dir.add(t_prot);

    dir.add(warp_tunnel(
        "t-prof-off",
        "ProfileOff",
        "awg3",
        "162.159.192.3:2408",
        "pub-off",
    ));

    let mut scanner = FakeScanner {
        hits: vec![Hit {
            awg: None,
            endpoint: "162.159.193.55:2408".to_owned(),
            handshake_ms: 10,
            ping_ms: 15,
            colo: "AMS".to_owned(),
            loc: "NL".to_owned(),
            warp: "on".to_owned(),
            tg_ok: false,
        }],
        ..Default::default()
    };
    let mut runtime = FakeRuntime::default();
    let mut orch = AutopilotOrchestrator::from_data(store.data());
    let writes_before = store.backend().writes;

    // 1. Чужой туннель при Failed (даже без аккаунта) → NotOwned, 0 сканов/PUT/записей на диск.
    let r_foreign = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "t-foreign".to_owned(),
                reason: "down".to_owned(),
                at_unix: 2000,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("foreign fail");
    assert_eq!(r_foreign.reactions[0].watch_status.state, WatchState::NotOwned);
    assert!(!r_foreign.reactions[0].swapped);

    // Добавляем аккаунт для проверки disabled/protected.
    store
        .update(|d| d.account = Some(primary.clone()))
        .expect("add account");
    let writes_with_acct = store.backend().writes;

    // 2. Выключенный туннель при Failed и Recovered → TargetStopped, никогда не включается, 0 PUT.
    let r_dis = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "t-disabled".to_owned(),
                reason: "down".to_owned(),
                at_unix: 2010,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("disabled fail");
    assert_eq!(r_dis.reactions[0].watch_status.state, WatchState::TargetStopped);
    assert!(!dir.get_mut(TargetMode::Kernel, "t-disabled").running);

    let r_dis_rec = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Recovered {
                tunnel_id: "t-disabled".to_owned(),
                at_unix: 2020,
                latency_ms: 12,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("disabled recovered ignored");
    assert_eq!(
        r_dis_rec.reactions[0].watch_status.state,
        WatchState::TargetStopped
    );
    assert_eq!(orch.stats().get("p-disabled").unwrap().checks_ok, 0);

    // 3. Чужой туннель при Recovered не переходит в Ok.
    let r_for_rec = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Recovered {
                tunnel_id: "t-foreign".to_owned(),
                at_unix: 2025,
                latency_ms: 10,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("foreign recovered ignored");
    assert_eq!(r_for_rec.reactions[0].watch_status.state, WatchState::NotOwned);

    // 4. Защищённый туннель → Protected, 0 сканов/PUT.
    let r_prot = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "t-protected".to_owned(),
                reason: "down".to_owned(),
                at_unix: 2030,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("protected fail");
    assert_eq!(r_prot.reactions[0].watch_status.state, WatchState::Protected);

    // 5. Выключенный профиль → полностью игнорируется (даже без чтения WAN).
    let wan_before = runtime.wan_calls.get();
    let r_off = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "t-prof-off".to_owned(),
                reason: "down".to_owned(),
                at_unix: 2040,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("disabled profile ignored");
    assert!(r_off.reactions.is_empty());
    assert_eq!(runtime.wan_calls.get(), wan_before);

    assert!(scanner.calls.is_empty());
    assert!(dir.swaps.is_empty());
    assert!(dir.renames.is_empty());
    assert_eq!(store.backend().writes, writes_with_acct);
    assert!(writes_with_acct >= writes_before);

    // 6. Прямая проверка OwnedPutGuard: каноничность id, владение, свежее чтение перед каждой мутацией
    // (включая rename), смена защиты/ошибка/неверный id или mode после хорошего чтения, запрет create.
    let owned_list = [
        "t-disabled".to_owned(),
        "t-protected".to_owned(),
        "t-prof-off".to_owned(),
    ];

    {
        let mut guard = OwnedPutGuard::new(&mut dir, &owned_list, true);

        // Чужой туннель → 403 NotOwned (0 чтений и 0 записей).
        let err_foreign = guard
            .swap_endpoint(
                TargetMode::Kernel,
                "t-foreign",
                "162.159.193.1:2408",
                &empty_swap_opts(),
            )
            .expect_err("foreign PUT must fail");
        assert_eq!(err_foreign.http_status(), 403);
        assert_eq!(err_foreign.code(), "freevpn.not_owned");

        // Неканонический id (пробелы, пустой, управляющий символ) → 400 InvalidInput, 0 записей.
        for bad_id in ["", " t-prof-off", "t-prof-off ", "t-prof-off\n"] {
            assert_eq!(
                guard
                    .get_tunnel(TargetMode::Kernel, bad_id)
                    .expect_err("noncanonical get")
                    .http_status(),
                400
            );
            assert_eq!(
                guard
                    .swap_endpoint(
                        TargetMode::Kernel,
                        bad_id,
                        "162.159.193.1:2408",
                        &empty_swap_opts(),
                    )
                    .expect_err("noncanonical swap")
                    .http_status(),
                400
            );
            assert_eq!(
                guard
                    .rename_tunnel(TargetMode::Kernel, bad_id, "New")
                    .expect_err("noncanonical rename")
                    .http_status(),
                400
            );
        }

        // Защищённый туннель → 403 NotOwned, 0 записей.
        let err_prot = guard
            .rename_tunnel(TargetMode::Kernel, "t-protected", "New")
            .expect_err("protected rename must fail");
        assert_eq!(err_prot.http_status(), 403);

        // Выключенный туннель (require_running=true) → 409 Conflict, 0 записей.
        let err_dis = guard
            .swap_endpoint(
                TargetMode::Kernel,
                "t-disabled",
                "162.159.193.1:2408",
                &empty_swap_opts(),
            )
            .expect_err("disabled PUT in autopilot guard must fail");
        assert_eq!(err_dis.http_status(), 409);

        // Создание в PUT-охраннике запрещено.
        let err_create = guard
            .create_tunnel(TargetMode::Kernel, "New", "[Interface]")
            .expect_err("create forbidden");
        assert_eq!(err_create.http_status(), 409);

        // Хорошее чтение t-prof-off проходит, а свежая запись на собственном работающем разрешена.
        let good = guard
            .get_tunnel(TargetMode::Kernel, "t-prof-off")
            .expect("good read");
        assert_eq!(good.id, "t-prof-off");
        guard
            .swap_endpoint(
                TargetMode::Kernel,
                "t-prof-off",
                "162.159.193.77:2408",
                &empty_swap_opts(),
            )
            .expect("verified owned running PUT allowed");
    }

    // 7. Отсутствие устаревшей верификации:
    // (a) смена protection после хорошего чтения блокирует swap_endpoint и rename_tunnel (0 записей).
    {
        let guard = OwnedPutGuard::new(&mut dir, &owned_list, true);
        guard
            .get_tunnel(TargetMode::Kernel, "t-prof-off")
            .expect("initial good read");
    }
    dir.get_mut(TargetMode::Kernel, "t-prof-off").protected = true;
    {
        let mut guard = OwnedPutGuard::new(&mut dir, &owned_list, true);
        let err_swap = guard
            .swap_endpoint(
                TargetMode::Kernel,
                "t-prof-off",
                "162.159.193.78:2408",
                &empty_swap_opts(),
            )
            .expect_err("changed protection blocks swap");
        assert_eq!(err_swap.http_status(), 403);
        let err_ren = guard
            .rename_tunnel(TargetMode::Kernel, "t-prof-off", "Renamed")
            .expect_err("changed protection blocks rename");
        assert_eq!(err_ren.http_status(), 403);
    }
    dir.get_mut(TargetMode::Kernel, "t-prof-off").protected = false;

    // (b) Ошибка get_tunnel после хорошего чтения: обе мутации (swap и rename) отклоняются, 0 записей.
    dir.get_unavailable_error = Some("504 core read failed".to_owned());
    {
        let mut guard = OwnedPutGuard::new(&mut dir, &owned_list, true);
        assert_eq!(
            guard
                .get_tunnel(TargetMode::Kernel, "t-prof-off")
                .expect_err("get fails")
                .http_status(),
            502
        );
        assert_eq!(
            guard
                .swap_endpoint(
                    TargetMode::Kernel,
                    "t-prof-off",
                    "162.159.193.79:2408",
                    &empty_swap_opts(),
                )
                .expect_err("swap fails after read error")
                .http_status(),
            502
        );
        assert_eq!(
            guard
                .rename_tunnel(TargetMode::Kernel, "t-prof-off", "Renamed")
                .expect_err("rename fails after read error")
                .http_status(),
            502
        );
    }
    dir.get_unavailable_error = None;

    // (c) Неверный id или неверный mode в ответе get_tunnel → 403 NotOwned и 0 записей.
    let mut wrong_id = warp_tunnel(
        "t-different",
        "Different",
        "awg3",
        "162.159.192.3:2408",
        "pub-off",
    );
    dir.get_override = Some(wrong_id.clone());
    {
        let mut guard = OwnedPutGuard::new(&mut dir, &owned_list, true);
        assert_eq!(
            guard
                .get_tunnel(TargetMode::Kernel, "t-prof-off")
                .expect_err("wrong id rejected on get")
                .http_status(),
            403
        );
        assert_eq!(
            guard
                .swap_endpoint(
                    TargetMode::Kernel,
                    "t-prof-off",
                    "162.159.193.80:2408",
                    &empty_swap_opts(),
                )
                .expect_err("wrong id rejected on swap")
                .http_status(),
            403
        );
        assert_eq!(
            guard
                .rename_tunnel(TargetMode::Kernel, "t-prof-off", "Renamed")
                .expect_err("wrong id rejected on rename")
                .http_status(),
            403
        );
    }

    wrong_id.id = "t-prof-off".to_owned();
    wrong_id.mode = TargetMode::Native;
    dir.get_override = Some(wrong_id);
    {
        let mut guard = OwnedPutGuard::new(&mut dir, &owned_list, true);
        assert_eq!(
            guard
                .get_tunnel(TargetMode::Kernel, "t-prof-off")
                .expect_err("wrong mode rejected on get")
                .http_status(),
            403
        );
        assert_eq!(
            guard
                .swap_endpoint(
                    TargetMode::Kernel,
                    "t-prof-off",
                    "162.159.193.81:2408",
                    &empty_swap_opts(),
                )
                .expect_err("wrong mode rejected on swap")
                .http_status(),
            403
        );
        assert_eq!(
            guard
                .rename_tunnel(TargetMode::Kernel, "t-prof-off", "Renamed")
                .expect_err("wrong mode rejected on rename")
                .http_status(),
            403
        );
    }
    dir.get_override = None;

    // (d) Смена protection МЕЖДУ swap_endpoint и rename_tunnel: rename_tunnel перечитывает свежо
    // и отклоняется с 403 без записи rename!
    dir.protect_after_swap = Some((TargetMode::Kernel, "t-prof-off".to_owned()));
    {
        let mut guard = OwnedPutGuard::new(&mut dir, &owned_list, true);
        guard
            .swap_endpoint(
                TargetMode::Kernel,
                "t-prof-off",
                "162.159.193.82:2408",
                &empty_swap_opts(),
            )
            .expect("swap succeeds before protection flips");
        let err_ren_after = guard
            .rename_tunnel(TargetMode::Kernel, "t-prof-off", "ShouldNotApply")
            .expect_err("rename after protection flip must fail");
        assert_eq!(err_ren_after.http_status(), 403);
    }
    dir.protect_after_swap = None;

    // Записались только 2 валидных swap_endpoint (до смены защиты), 0 renames, 0 creates!
    assert_eq!(dir.swaps.len(), 2);
    assert_eq!(dir.swaps[0].2, "162.159.193.77:2408");
    assert_eq!(dir.swaps[1].2, "162.159.193.82:2408");
    assert!(dir.renames.is_empty());
    assert!(dir.creates.is_empty());
}

// B37, B38, B49, B51, B62: обработка tunnel.changed и tunnel.deleted через свежие чтения,
// динамическая подписка/отписка PingCheck, сброс awaiting_next_event при внешней смене endpoint,
// очистка устаревших привязок и apply_config.
#[test]
fn b37_b38_b49_b51_tunnel_changed_deleted_and_apply_config() {
    let primary = make_warp_account(20);
    let own_ta = make_warp_account(21);

    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    store
        .update(|d| {
            d.account = Some(primary.clone());
            d.owned = vec!["t-warp".to_owned()];
            d.tunnel_accounts.push(TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-warp".to_owned(),
                account: own_ta.clone(),
            });
            d.config = FreeVpnConfig {
                profile_mode: ProfileMode::Single,
                active_profile_id: "pw".to_owned(),
                auto_rename: false,
                profiles: vec![Profile {
                    id: "pw".to_owned(),
                    name: "WARP".to_owned(),
                    enabled: true,
                    target_mode: TargetMode::Kernel,
                    target_id: "t-warp".to_owned(),
                    filters: Filters::default(),
                    provider: ProviderKind::Warp,
                }],
                ..FreeVpnConfig::default()
            };
        })
        .expect("seed");

    let mut dir = FakeDir::default();
    dir.add(warp_tunnel(
        "t-warp",
        "WARP",
        "awg0",
        "162.159.192.1:2408",
        &own_ta.public_key,
    ));
    dir.add(warp_tunnel(
        "t-other",
        "Other",
        "awg8",
        "162.159.192.8:2408",
        "pub-other",
    ));

    let mut scanner = FakeScanner {
        hits: vec![Hit {
            awg: None,
            endpoint: "162.159.193.10:2408".to_owned(),
            handshake_ms: 10,
            ping_ms: 20,
            colo: "FRA".to_owned(),
            loc: "DE".to_owned(),
            warp: "on".to_owned(),
            tg_ok: false,
        }],
        ..Default::default()
    };
    let mut runtime = FakeRuntime::default();
    let mut orch = AutopilotOrchestrator::from_data(store.data());

    orch.handle_event(
        &CoreEvent::Connected { at_unix: 3000 },
        &mut store,
        &mut dir,
        &mut scanner,
        &mut runtime,
    )
    .expect("connected");
    assert!(orch.subscriptions().contains("t-warp"));

    // 1. Посторонний туннель в tunnel.changed и tunnel.deleted — 0 чтений, 0 записей, 0 событий.
    let gets_before = dir.get_calls.get();
    let writes_before = store.backend().writes;
    let pub_before = runtime.published.len();
    orch.handle_event(
        &CoreEvent::TunnelChanged {
            tunnel_id: "t-other".to_owned(),
            at_unix: 3010,
        },
        &mut store,
        &mut dir,
        &mut scanner,
        &mut runtime,
    )
    .expect("unrelated changed");
    orch.handle_event(
        &CoreEvent::TunnelDeleted {
            tunnel_id: "t-other".to_owned(),
            at_unix: 3015,
        },
        &mut store,
        &mut dir,
        &mut scanner,
        &mut runtime,
    )
    .expect("unrelated deleted");
    assert_eq!(dir.get_calls.get(), gets_before);
    assert_eq!(store.backend().writes, writes_before);
    assert_eq!(runtime.published.len(), pub_before);

    // 2. Пользователь выключил t-warp → tunnel.changed делает свежее чтение и отписывает от PingCheck.
    dir.get_mut(TargetMode::Kernel, "t-warp").running = false;
    let rep_stop = orch
        .handle_event(
            &CoreEvent::TunnelChanged {
                tunnel_id: "t-warp".to_owned(),
                at_unix: 3020,
            },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("changed to stopped");
    assert_eq!(dir.get_calls.get(), gets_before + 1);
    assert_eq!(rep_stop.subscriptions_synced, Some(BTreeSet::new()));
    assert!(orch.subscriptions().is_empty());
    assert_eq!(
        orch.watch_statuses().get("pw").unwrap().state,
        WatchState::TargetStopped
    );
    assert!(dir.swaps.is_empty());

    // 3. Пользователь снова включил t-warp → tunnel.changed возвращает подписку PingCheck.
    dir.get_mut(TargetMode::Kernel, "t-warp").running = true;
    let rep_start = orch
        .handle_event(
            &CoreEvent::TunnelChanged {
                tunnel_id: "t-warp".to_owned(),
                at_unix: 3030,
            },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("changed to running");
    assert!(
        rep_start
            .subscriptions_synced
            .as_ref()
            .is_some_and(|s| s.contains("t-warp"))
    );
    assert_eq!(orch.watch_statuses().get("pw").unwrap().state, WatchState::Idle);

    // 4. Выполняем swap, затем внешняя смена endpoint + tunnel.changed
    // обновляет endpoint в наблюдении без записи на диск.
    orch.handle_event(
        &CoreEvent::PingCheck(PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "down".to_owned(),
            at_unix: 3040,
        }),
        &mut store,
        &mut dir,
        &mut scanner,
        &mut runtime,
    )
    .expect("swap ok");
    assert!(!orch.watch_statuses().get("pw").unwrap().awaiting_next_event);

    dir.get_mut(TargetMode::Kernel, "t-warp").endpoint = "162.159.199.99:2408".to_owned();
    let writes_before_ext = store.backend().writes;
    orch.handle_event(
        &CoreEvent::TunnelChanged {
            tunnel_id: "t-warp".to_owned(),
            at_unix: 3050,
        },
        &mut store,
        &mut dir,
        &mut scanner,
        &mut runtime,
    )
    .expect("external endpoint changed");
    assert!(!orch.watch_statuses().get("pw").unwrap().awaiting_next_event);
    assert_eq!(
        orch.watch_statuses().get("pw").unwrap().endpoint,
        "162.159.199.99:2408"
    );
    assert_eq!(store.backend().writes, writes_before_ext);

    // 5. apply_config с чужим туннелем отклоняется 403 без изменения файла данных.
    let mut bad_cfg = store.data().config.clone();
    bad_cfg.profiles[0].target_id = "t-other".to_owned();
    let err_cfg = orch
        .apply_config(
            &mut store,
            &dir,
            &mut runtime,
            ApplyConfigRequest {
                config: bad_cfg,
                salt: 42,
                now_unix: 3055,
            },
        )
        .expect_err("unowned profile rejected");
    assert_eq!(err_cfg.http_status(), 403);
    assert_eq!(store.data().config.profiles[0].target_id, "t-warp");

    // 6. tunnel.deleted для t-warp (включая stale pending_op и tunnel_account):
    // очищает owned, tunnel_accounts, pending_ops, отписывает PingCheck, публикует события.
    store
        .update(|d| {
            d.upsert_pending_op(PendingTunnelOp {
                kind: PendingOpKind::WarpSwap,
                target_mode: TargetMode::Kernel,
                target_id: "t-warp".to_owned(),
                profile_id: "pw".to_owned(),
                old_endpoint: "162.159.199.99:2408".to_owned(),
                target_endpoint: "162.159.193.20:2408".to_owned(),
                target_peer_public_key: String::new(),
                target_name: String::new(),
                started_at_unix: 3058,
                tunnel_applied: false,
            });
        })
        .expect("seed pending");
    dir.tunnels.remove(&(TargetMode::Kernel, "t-warp".to_owned()));

    let rep_del = orch
        .handle_event(
            &CoreEvent::TunnelDeleted {
                tunnel_id: "t-warp".to_owned(),
                at_unix: 3060,
            },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("deleted");
    assert_eq!(rep_del.pruned_tunnel_accounts, 1);
    assert!(!store.is_owned("t-warp"));
    assert!(store.data().tunnel_accounts.is_empty());
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(rep_del.subscriptions_synced, Some(BTreeSet::new()));
    assert!(orch.subscriptions().is_empty());
    assert_eq!(runtime.reported_owned.last(), Some(&BTreeSet::new()));
    assert_eq!(
        orch.watch_statuses().get("pw").unwrap().state,
        WatchState::TargetMissing
    );
    assert!(rep_del.published.contains(&ModuleEvent::StateInvalidated {
        reason: "tunnel_deleted"
    }));

    // Запоздалый Failed по удалённому туннелю не запускает ни скан, ни PUT.
    let scans_before = scanner.calls.len();
    let swaps_before = dir.swaps.len();
    orch.handle_event(
        &CoreEvent::PingCheck(PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "late_fail".to_owned(),
            at_unix: 3070,
        }),
        &mut store,
        &mut dir,
        &mut scanner,
        &mut runtime,
    )
    .expect("late fail harmless");
    assert_eq!(scanner.calls.len(), scans_before);
    assert_eq!(dir.swaps.len(), swaps_before);
}

// B48, B52, B62: долговечное восстановление после краша (NotApplied, AppliedOnRouter,
// Superseded, StillUnreachable) и сбоя записи AWGM_DATA_FILE после успешного PUT
// без слепой повторной отправки swap_endpoint.
#[test]
fn b48_b52_b62_durable_recovery_on_crash_ambiguous_put_and_storage_failure() {
    let primary = make_warp_account(30);
    let mut store = TestStore::open(NthFailBackend::default()).expect("store");
    store
        .update(|d| {
            d.account = Some(primary.clone());
            d.owned = vec!["t-warp".to_owned()];
            d.config = FreeVpnConfig {
                profile_mode: ProfileMode::Single,
                active_profile_id: "pw".to_owned(),
                auto_rename: true,
                profiles: vec![Profile {
                    id: "pw".to_owned(),
                    name: "WARP HEL".to_owned(),
                    enabled: true,
                    target_mode: TargetMode::Kernel,
                    target_id: "t-warp".to_owned(),
                    filters: Filters::default(),
                    provider: ProviderKind::Warp,
                }],
                ..FreeVpnConfig::default()
            };
        })
        .expect("seed");

    let mut dir = FakeDir::default();
    dir.add(warp_tunnel(
        "t-warp",
        "WARP HEL",
        "awg0",
        "162.159.192.1:2408",
        &primary.public_key,
    ));
    let mut scanner = FakeScanner {
        hits: vec![Hit {
            awg: None,
            endpoint: "162.159.193.55:2408".to_owned(),
            handshake_ms: 10,
            ping_ms: 17,
            colo: "AMS".to_owned(),
            loc: "NL".to_owned(),
            warp: "on".to_owned(),
            tg_ok: false,
        }],
        ..Default::default()
    };
    let mut runtime = FakeRuntime::default();

    // --- 1. Сбой финальной записи (2-я запись в ходе Failed) ПОСЛЕ успешного PUT ---
    let mut orch = AutopilotOrchestrator::from_data(store.data());
    let next_write_num = store.backend().inner.writes + 2; // 1-я = record_pending (ок), 2-я = commit (ошибка)
    store.backend_mut().fail_on_write_number = Some(next_write_num);

    let err = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "t-warp".to_owned(),
                reason: "down".to_owned(),
                at_unix: 4000,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect_err("final persist failure must propagate 500");
    assert_eq!(err.http_status(), 500);
    assert_eq!(dir.swaps.len(), 1);
    assert!(store.data().has_pending_op(TargetMode::Kernel, "t-warp"));
    assert_eq!(
        orch.watch_statuses().get("pw").unwrap().state,
        WatchState::PendingRecovery
    );

    // Повторный Failed при PendingRecovery заблокирован (0 сканов, 0 PUT).
    let rep_blocked = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "t-warp".to_owned(),
                reason: "still_down".to_owned(),
                at_unix: 4010,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("blocked while pending");
    assert_eq!(
        rep_blocked.reactions[0].watch_status.state,
        WatchState::PendingRecovery
    );
    assert_eq!(scanner.calls.len(), 1);
    assert_eq!(dir.swaps.len(), 1);

    // Ядро временно недоступно при recover_pending → fail-closed, pending остаётся.
    dir.get_unavailable_error = Some("503 core down".to_owned());
    let unreach = orch
        .recover_pending(&mut store, &dir, &mut runtime)
        .expect("recover fail-closed");
    assert!(unreach.has_unresolved_pending);
    assert_eq!(unreach.recovered[0].outcome, PendingOpOutcome::StillUnreachable);
    assert!(store.data().has_pending_op(TargetMode::Kernel, "t-warp"));
    dir.get_unavailable_error = None;

    // Ядро и диск восстановились → recover_pending подтверждает AppliedOnRouter БЕЗ второго PUT!
    let rec = orch
        .recover_pending(&mut store, &dir, &mut runtime)
        .expect("recover applied");
    assert!(!rec.has_unresolved_pending);
    assert_eq!(
        rec.recovered[0].outcome,
        PendingOpOutcome::AppliedOnRouter {
            endpoint: "162.159.193.55:2408".to_owned()
        }
    );
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(dir.swaps.len(), 1);
    assert_eq!(store.data().history.len(), 1);
    assert!(store.data().history[0].ok);
    assert_eq!(store.data().config.profiles[0].name, "WARP AMS");

    // --- 2. Неопределённый таймаут PUT (применился на роутере) + краш/рестарт + tunnel.changed ---
    orch.handle_event(
        &CoreEvent::PingCheck(PingCheckEvent::Recovered {
            tunnel_id: "t-warp".to_owned(),
            at_unix: 4050,
            latency_ms: 14,
        }),
        &mut store,
        &mut dir,
        &mut scanner,
        &mut runtime,
    )
    .expect("recovered");

    scanner.hits[0].endpoint = "162.159.193.66:2408".to_owned();
    dir.swap_unavailable_error = Some("504 ndms_timeout".to_owned());
    dir.apply_on_ambiguous_swap = true;
    let amb = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "t-warp".to_owned(),
                reason: "timeout".to_owned(),
                at_unix: 4100,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("ambiguous recorded");
    assert_eq!(
        amb.reactions[0].watch_status.state,
        WatchState::PendingRecovery
    );
    assert!(store.data().has_pending_op(TargetMode::Kernel, "t-warp"));
    dir.swap_unavailable_error = None;
    dir.apply_on_ambiguous_swap = false;

    // Краш и рестарт процесса: новый оркестратор поднимается из store.data().
    drop(orch);
    let mut restarted = AutopilotOrchestrator::from_data(store.data());
    assert_eq!(
        restarted.watch_statuses().get("pw").unwrap().state,
        WatchState::PendingRecovery
    );

    // Событие tunnel.changed восстанавливает AppliedOnRouter перечитыванием без повторного PUT.
    let rep_tc = restarted
        .handle_event(
            &CoreEvent::TunnelChanged {
                tunnel_id: "t-warp".to_owned(),
                at_unix: 4120,
            },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("tunnel.changed recovery");
    assert_eq!(
        rep_tc.recovered[0].outcome,
        PendingOpOutcome::AppliedOnRouter {
            endpoint: "162.159.193.66:2408".to_owned()
        }
    );
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(dir.swaps.len(), 1);
    assert_eq!(
        restarted.watch_statuses().get("pw").unwrap().endpoint,
        "162.159.193.66:2408"
    );

    // --- 3. Краш после Phase 1 до применения PUT (NotApplied) → Connected очищает без повтора ---
    store
        .update(|d| {
            d.upsert_pending_op(PendingTunnelOp {
                kind: PendingOpKind::WarpSwap,
                target_mode: TargetMode::Kernel,
                target_id: "t-warp".to_owned(),
                profile_id: "pw".to_owned(),
                old_endpoint: "162.159.193.66:2408".to_owned(),
                target_endpoint: "162.159.193.77:2408".to_owned(),
                target_peer_public_key: String::new(),
                target_name: String::new(),
                started_at_unix: 4200,
                tunnel_applied: false,
            });
        })
        .expect("seed not-applied");
    let mut restarted2 = AutopilotOrchestrator::from_data(store.data());
    let conn_na = restarted2
        .handle_event(
            &CoreEvent::Connected { at_unix: 4210 },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("connected not-applied");
    assert_eq!(conn_na.recovered[0].outcome, PendingOpOutcome::NotApplied);
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(dir.swaps.len(), 1);
    assert_eq!(
        restarted2.watch_statuses().get("pw").unwrap().state,
        WatchState::Degraded
    );
    assert!(
        !restarted2
            .watch_statuses()
            .get("pw")
            .unwrap()
            .awaiting_next_event
    );

    // --- 4. Внешняя смена endpoint до восстановления (Superseded) ---
    store
        .update(|d| {
            d.upsert_pending_op(PendingTunnelOp {
                kind: PendingOpKind::WarpSwap,
                target_mode: TargetMode::Kernel,
                target_id: "t-warp".to_owned(),
                profile_id: "pw".to_owned(),
                old_endpoint: "162.159.193.66:2408".to_owned(),
                target_endpoint: "162.159.193.88:2408".to_owned(),
                target_peer_public_key: String::new(),
                target_name: String::new(),
                started_at_unix: 4300,
                tunnel_applied: false,
            });
        })
        .expect("seed superseded");
    dir.get_mut(TargetMode::Kernel, "t-warp").endpoint = "162.159.199.1:2408".to_owned();
    let mut restarted3 = AutopilotOrchestrator::from_data(store.data());
    let conn_sup = restarted3
        .handle_event(
            &CoreEvent::Connected { at_unix: 4310 },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("connected superseded");
    assert_eq!(
        conn_sup.recovered[0].outcome,
        PendingOpOutcome::Superseded {
            actual_endpoint: "162.159.199.1:2408".to_owned()
        }
    );
    assert!(store.data().pending_ops.is_empty());
    assert!(
        !restarted3
            .watch_statuses()
            .get("pw")
            .unwrap()
            .awaiting_next_event
    );
}

// B16, B41, B42, B51, B52, B60: отказоустойчивость на всех границах ошибок
// (WAN error, list_tunnels error, get_tunnel error, Phase 1 disk error, StreamReconnected,
// индивидуальный tunnel_account без основного слота, ручной WARP/Proton swap).
#[test]
fn b16_b41_b42_b51_b52_b60_error_paths_and_manual_swap_orchestration() {
    let tun_acct = make_warp_account(40);
    let proton = make_proton_account(41);

    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    store
        .update(|d| {
            // Основной слот WARP пуст, но есть индивидуальный tunnel_account для t-warp (B16/B51).
            d.account = None;
            d.proton = Some(proton.clone());
            d.owned = vec!["t-warp".to_owned(), "t-proton".to_owned()];
            d.tunnel_accounts.push(TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-warp".to_owned(),
                account: tun_acct.clone(),
            });
            d.config = FreeVpnConfig {
                profile_mode: ProfileMode::Multi,
                auto_rename: false,
                profiles: vec![
                    Profile {
                        id: "pw".to_owned(),
                        name: "WARP".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Kernel,
                        target_id: "t-warp".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Warp,
                    },
                    Profile {
                        id: "pp".to_owned(),
                        name: "ProtonVPN".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Native,
                        target_id: "t-proton".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Proton,
                    },
                ],
                ..FreeVpnConfig::default()
            };
        })
        .expect("seed");

    let mut dir = FakeDir::default();
    dir.add(warp_tunnel(
        "t-warp",
        "WARP",
        "awg0",
        "162.159.192.1:2408",
        &tun_acct.public_key,
    ));
    dir.add(proton_tunnel(
        "t-proton",
        "ProtonVPN",
        "nwg2",
        "203.0.113.10:51820",
        &proton.public_key,
    ));
    dir.add(warp_tunnel(
        "t-foreign",
        "Foreign",
        "awg9",
        "162.159.192.9:2408",
        "pub-f",
    ));

    let mut scanner = FakeScanner {
        hits: vec![Hit {
            awg: None,
            endpoint: "162.159.193.10:2408".to_owned(),
            handshake_ms: 10,
            ping_ms: 18,
            colo: "FRA".to_owned(),
            loc: "DE".to_owned(),
            warp: "on".to_owned(),
            tg_ok: false,
        }],
        ..Default::default()
    };
    let mut runtime = FakeRuntime::default();
    let mut orch = AutopilotOrchestrator::from_data(store.data());

    // 1. Ошибка list_tunnels на Connected → fail-closed (owned не очищается, 0 записей).
    let writes_before = store.backend().writes;
    dir.list_error = Some("502 core unavailable".to_owned());
    let err_conn = orch
        .handle_event(
            &CoreEvent::Connected { at_unix: 5000 },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect_err("connected must fail closed");
    assert_eq!(err_conn.http_status(), 502);
    assert!(store.is_owned("t-warp"));
    assert!(store.is_owned("t-proton"));
    assert_eq!(store.backend().writes, writes_before);
    dir.list_error = None;

    // 2. Ошибка get_tunnel (TunnelsUnavailable) на TunnelChanged → fail-closed.
    dir.get_unavailable_error = Some("504 timeout".to_owned());
    let err_tc = orch
        .handle_event(
            &CoreEvent::TunnelChanged {
                tunnel_id: "t-warp".to_owned(),
                at_unix: 5005,
            },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect_err("tunnel.changed must propagate unavailable");
    assert_eq!(err_tc.http_status(), 502);
    dir.get_unavailable_error = None;

    // 3. Ошибка wan_status на Failed → fail-closed, 0 сканов и 0 PUT.
    runtime.wan_error = Some("wan status unavailable".to_owned());
    let err_wan = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "t-warp".to_owned(),
                reason: "down".to_owned(),
                at_unix: 5010,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect_err("wan error must fail closed");
    assert_eq!(err_wan.http_status(), 502);
    assert!(scanner.calls.is_empty());
    assert!(dir.swaps.is_empty());
    runtime.wan_error = None;

    // 4. Ошибка записи Phase 1 (record_pending) → 0 вызовов PUT swap_endpoint!
    store.backend_mut().fail_next_save = Some("ro flash".to_owned());
    let err_p1 = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "t-warp".to_owned(),
                reason: "down".to_owned(),
                at_unix: 5020,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect_err("phase 1 persist failure must abort before PUT");
    assert_eq!(err_p1.http_status(), 500);
    assert!(dir.swaps.is_empty());
    assert!(store.data().pending_ops.is_empty());

    // 5. Успешный swap WARP по индивидуальному tunnel_account даже при account == None (B16/B51).
    let rep_ta = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "t-warp".to_owned(),
                reason: "down".to_owned(),
                at_unix: 5030,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("swap using individual tunnel_account");
    assert!(rep_ta.reactions[0].swapped);
    assert_eq!(dir.swaps.len(), 1);
    assert_eq!(scanner.calls.last().unwrap().0, tun_acct.public_key);

    // 6. StreamReconnected не синтезирует провалов и синхронизирует только owned.
    let rep_re = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::StreamReconnected),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("stream reconnected");
    assert!(rep_re.reactions.is_empty());
    assert!(!orch.watch_statuses().get("pw").unwrap().awaiting_next_event);
    assert!(
        rep_re
            .subscriptions_synced
            .as_ref()
            .is_some_and(|s| s.contains("t-warp") && !s.contains("t-foreign"))
    );

    // 7. Ручной swap чужого туннеля отклоняется 403 с 0 PUT и 0 записей.
    let foreign_req = warp_swap_req(TargetMode::Kernel, "t-foreign", "162.159.193.99:2408");
    let err_manual_foreign = orch
        .execute_manual_warp_swap(
            &mut store,
            &mut dir,
            &mut runtime,
            &foreign_req,
            ManualSwapContext {
                salt: 1,
                now_unix: 5040,
            },
        )
        .expect_err("manual swap on foreign must fail 403");
    assert_eq!(err_manual_foreign.http_status(), 403);
    assert_eq!(dir.swaps.len(), 1);

    // 8. Однозначная ошибка ядра при ручном WARP swap чисто снимает Phase 1 pending_ops.
    dir.swap_definite_error = Some("bad payload".to_owned());
    let warp_req = warp_swap_req(TargetMode::Kernel, "t-warp", "162.159.193.99:2408");
    let err_def = orch
        .execute_manual_warp_swap(
            &mut store,
            &mut dir,
            &mut runtime,
            &warp_req,
            ManualSwapContext {
                salt: 2,
                now_unix: 5050,
            },
        )
        .expect_err("definite manual swap error");
    assert_eq!(err_def.http_status(), 400);
    assert!(store.data().pending_ops.is_empty());
    dir.swap_definite_error = None;

    // 9. Успешный ручной WARP swap сбрасывает awaiting_next_event и публикует StateInvalidated.
    let res_warp = orch
        .execute_manual_warp_swap(
            &mut store,
            &mut dir,
            &mut runtime,
            &warp_req,
            ManualSwapContext {
                salt: 3,
                now_unix: 5060,
            },
        )
        .expect("manual warp swap ok");
    assert_eq!(res_warp.endpoint, "162.159.193.99:2408");
    assert!(!orch.watch_statuses().get("pw").unwrap().awaiting_next_event);
    assert!(runtime.published.contains(&ModuleEvent::StateInvalidated {
        reason: "manual_swap"
    }));

    // 10. Неопределённый таймаут на ручном Proton swap оставляет pending и блокирует автопилот до recovery.
    dir.swap_unavailable_error = Some("504 timeout".to_owned());
    dir.apply_on_ambiguous_swap = true;
    let proton_req = proton_swap_req(TargetMode::Native, "t-proton", "203.0.113.20:51820");
    let err_p_amb = orch
        .execute_manual_proton_swap(&mut store, &mut dir, &mut runtime, &proton_req, 5070)
        .expect_err("ambiguous manual proton swap");
    assert_eq!(err_p_amb.http_status(), 502);
    assert!(store.data().has_pending_op(TargetMode::Native, "t-proton"));
    assert_eq!(
        orch.watch_statuses().get("pp").unwrap().state,
        WatchState::PendingRecovery
    );
    dir.swap_unavailable_error = None;
    dir.apply_on_ambiguous_swap = false;

    let swaps_before_rec = dir.swaps.len();
    let rec_p = orch
        .recover_pending(&mut store, &dir, &mut runtime)
        .expect("recover manual proton swap");
    assert_eq!(
        rec_p.recovered[0].outcome,
        PendingOpOutcome::AppliedOnRouter {
            endpoint: "203.0.113.20:51820".to_owned()
        }
    );
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(dir.swaps.len(), swaps_before_rec); // без повторной отправки PUT
}

// B41, B42, B52, B62:
// 1) отклонение дублирующейся/несогласованной или неканонической живой идентичности на `connected`
//    ДО любой очистки `owned`/`tunnel_accounts`/`pending_ops`;
// 2) защита `rename_tunnel` при смене `protected` сразу после `swap_endpoint` в контуре `Failed`;
// 3) сохранённый маркер `pending_ops` остаётся восстановимым при отказе снятия/финального сохранения
//    как в ручном `swap`, так и в автопилоте.
#[test]
fn b41_b42_b52_b62_connected_rejects_inconsistent_identity_and_pending_stays_recoverable() {
    let primary = make_warp_account(50);
    let own_ta = make_warp_account(51);

    let mut store = TestStore::open(NthFailBackend::default()).expect("store");
    store
        .update(|d| {
            d.account = Some(primary.clone());
            d.owned = vec!["t-warp".to_owned(), "t-stale".to_owned()];
            d.tunnel_accounts.push(TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-stale".to_owned(),
                account: own_ta.clone(),
            });
            d.config = FreeVpnConfig {
                profile_mode: ProfileMode::Single,
                active_profile_id: "pw".to_owned(),
                auto_rename: true,
                profiles: vec![Profile {
                    id: "pw".to_owned(),
                    name: "WARP HEL".to_owned(),
                    enabled: true,
                    target_mode: TargetMode::Kernel,
                    target_id: "t-warp".to_owned(),
                    filters: Filters::default(),
                    provider: ProviderKind::Warp,
                }],
                ..FreeVpnConfig::default()
            };
        })
        .expect("seed");

    let mut dir = FakeDir::default();
    let live_warp = warp_tunnel(
        "t-warp",
        "WARP HEL",
        "awg0",
        "162.159.192.1:2408",
        &primary.public_key,
    );
    dir.add(live_warp.clone());

    let mut scanner = FakeScanner {
        hits: vec![Hit {
            awg: None,
            endpoint: "162.159.193.10:2408".to_owned(),
            handshake_ms: 10,
            ping_ms: 16,
            colo: "FRA".to_owned(),
            loc: "DE".to_owned(),
            warp: "on".to_owned(),
            tg_ok: false,
        }],
        ..Default::default()
    };
    let mut runtime = FakeRuntime::default();
    let mut orch = AutopilotOrchestrator::from_data(store.data());

    // 1a. Дублирующийся id с противоречивыми режимами в list_tunnels → 502 ДО очистки t-stale!
    let mut conflicting_native = live_warp.clone();
    conflicting_native.mode = TargetMode::Native;
    conflicting_native.protected = true;
    dir.list_override = Some(vec![live_warp.clone(), conflicting_native]);
    let writes_before = store.backend().inner.writes;
    let err_dup_mode = orch
        .handle_event(
            &CoreEvent::Connected { at_unix: 6000 },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect_err("duplicate cross-mode id must be rejected before pruning");
    assert_eq!(err_dup_mode.http_status(), 502);
    assert!(store.is_owned("t-stale"));
    assert_eq!(store.data().tunnel_accounts.len(), 1);
    assert_eq!(store.backend().inner.writes, writes_before);
    assert!(runtime.reported_owned.is_empty());
    assert!(runtime.synced_subscriptions.is_empty());

    // 1b. Дублирующийся id в одном режиме с разным состоянием → 502 ДО очистки!
    let mut conflicting_same = live_warp.clone();
    conflicting_same.running = false;
    dir.list_override = Some(vec![live_warp.clone(), conflicting_same]);
    let err_dup_same = orch
        .handle_event(
            &CoreEvent::Connected { at_unix: 6005 },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect_err("duplicate same-mode id must be rejected");
    assert_eq!(err_dup_same.http_status(), 502);
    assert!(store.is_owned("t-stale"));
    assert_eq!(store.backend().inner.writes, writes_before);

    // 1c. Неканонический id (с пробелом) в list_tunnels → 502 ДО очистки!
    let mut noncanon = live_warp.clone();
    noncanon.id = " t-warp ".to_owned();
    dir.list_override = Some(vec![noncanon]);
    let err_noncanon = orch
        .handle_event(
            &CoreEvent::Connected { at_unix: 6010 },
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect_err("noncanonical live id must be rejected");
    assert_eq!(err_noncanon.http_status(), 502);
    assert!(store.is_owned("t-stale"));
    assert_eq!(store.backend().inner.writes, writes_before);
    dir.list_override = None;

    // 2. Автопилот: защита включается сразу после swap_endpoint, до rename_tunnel →
    // swap подтверждается, но rename_tunnel блокируется OwnedPutGuard (0 renames, имя не меняется).
    dir.protect_after_swap = Some((TargetMode::Kernel, "t-warp".to_owned()));
    let rep_swap = orch
        .handle_event(
            &CoreEvent::PingCheck(PingCheckEvent::Failed {
                tunnel_id: "t-warp".to_owned(),
                reason: "down".to_owned(),
                at_unix: 6020,
            }),
            &mut store,
            &mut dir,
            &mut scanner,
            &mut runtime,
        )
        .expect("swap ok, protected rename safely skipped");
    assert!(rep_swap.reactions[0].swapped);
    assert_eq!(dir.swaps.len(), 1);
    assert!(dir.renames.is_empty());
    assert_eq!(store.data().config.profiles[0].name, "WARP HEL");
    dir.protect_after_swap = None;
    dir.get_mut(TargetMode::Kernel, "t-warp").protected = false;

    // 3a. Ручной swap: однозначный отказ PUT + сбой записи abort_pending на диск →
    // маркер Phase 1 остаётся на диске и в памяти (PendingRecovery), затем чисто восстанавливается как NotApplied.
    dir.swap_definite_error = Some("400 bad endpoint".to_owned());
    let next_w = store.backend().inner.writes + 2; // 1-я = record_pending (ок), 2-я = abort_pending (сбой)
    store.backend_mut().fail_on_write_number = Some(next_w);
    let manual_req = warp_swap_req(TargetMode::Kernel, "t-warp", "162.159.193.20:2408");
    let err_m1 = orch
        .execute_manual_warp_swap(
            &mut store,
            &mut dir,
            &mut runtime,
            &manual_req,
            ManualSwapContext {
                salt: 1,
                now_unix: 6030,
            },
        )
        .expect_err("definite error returned");
    assert_eq!(err_m1.http_status(), 400);
    assert!(store.data().has_pending_op(TargetMode::Kernel, "t-warp"));
    assert_eq!(
        orch.watch_statuses().get("pw").unwrap().state,
        WatchState::PendingRecovery
    );
    dir.swap_definite_error = None;

    // Восстановление снимает оставшийся маркер как NotApplied без повторного PUT.
    let rec_na = orch
        .recover_pending(&mut store, &dir, &mut runtime)
        .expect("recover leftover definite pending");
    assert_eq!(rec_na.recovered[0].outcome, PendingOpOutcome::NotApplied);
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(dir.swaps.len(), 1);

    // 3b. Ручной swap: PUT прошёл успешно, но финальная запись на диск отказала (500) →
    // маркер остаётся на диске и в памяти, recover_pending подтверждает AppliedOnRouter без второго PUT!
    let next_w2 = store.backend().inner.writes + 2; // 1-я = record_pending (ок), 2-я = commit (сбой)
    store.backend_mut().fail_on_write_number = Some(next_w2);
    let err_m2 = orch
        .execute_manual_warp_swap(
            &mut store,
            &mut dir,
            &mut runtime,
            &manual_req,
            ManualSwapContext {
                salt: 2,
                now_unix: 6040,
            },
        )
        .expect_err("final manual persist fails 500");
    assert_eq!(err_m2.http_status(), 500);
    assert_eq!(dir.swaps.len(), 2);
    assert!(store.data().has_pending_op(TargetMode::Kernel, "t-warp"));
    assert_eq!(
        orch.watch_statuses().get("pw").unwrap().state,
        WatchState::PendingRecovery
    );

    let rec_applied = orch
        .recover_pending(&mut store, &dir, &mut runtime)
        .expect("recover applied manual swap");
    assert_eq!(
        rec_applied.recovered[0].outcome,
        PendingOpOutcome::AppliedOnRouter {
            endpoint: "162.159.193.20:2408".to_owned()
        }
    );
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(dir.swaps.len(), 2); // повторной записи PUT не было!
}

// MODULES.md §9 (`tunnel.check`): форма {"id","state":"failed"|"recovered"},
// повторные `failed` (в т.ч. без timestamp и после неудачного скана) дают ровно 1 замену
// на каждое событие без блокировки до `recovered`; `recovered` обновляет статус без записи флеша.
#[test]
fn b49_b52_tunnel_check_section9_repeated_failed_and_recovered() {
    let failed_payload: TunnelCheckPayload =
        serde_json::from_str(r#"{"id":"t-warp","state":"failed"}"#).expect("parse failed");
    assert_eq!(
        failed_payload,
        TunnelCheckPayload {
            id: "t-warp".to_owned(),
            state: TunnelCheckState::Failed,
        }
    );
    let recovered_payload: TunnelCheckPayload =
        serde_json::from_str(r#"{"id":"t-warp","state":"recovered"}"#).expect("parse recovered");
    assert_eq!(recovered_payload.state, TunnelCheckState::Recovered);
    assert!(
        serde_json::from_str::<TunnelCheckPayload>(r#"{"id":"t-warp","state":"unknown"}"#).is_err()
    );
    assert!(
        serde_json::from_str::<TunnelCheckPayload>(
            r#"{"id":"t-warp","state":"failed","extra":1}"#
        )
        .is_err()
    );

    let primary = make_warp_account(91);
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    store
        .update(|d| {
            d.account = Some(primary.clone());
            d.owned = vec!["t-warp".to_owned()];
            d.config = FreeVpnConfig {
                profile_mode: ProfileMode::Multi,
                auto_rename: false,
                profiles: vec![Profile {
                    id: "pw".to_owned(),
                    name: "WARP".to_owned(),
                    enabled: true,
                    target_mode: TargetMode::Kernel,
                    target_id: "t-warp".to_owned(),
                    filters: Filters::default(),
                    provider: ProviderKind::Warp,
                }],
                ..FreeVpnConfig::default()
            };
        })
        .expect("seed");

    let mut dir = FakeDir::default();
    dir.add(TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-warp".to_owned(),
        name: "WARP".to_owned(),
        iface: "awg0".to_owned(),
        endpoint: "162.159.193.1:2408".to_owned(),
        address_v4: "172.16.0.2/32".to_owned(),
        local_public_key: primary.public_key.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    let mut runtime = FakeRuntime::default();
    let mut orch = AutopilotOrchestrator::from_data(store.data());

    // 1. Первый `tunnel.check` failed (at_unix=0): сканер не нашёл узлов -> Degraded, но БЕЗ блокировки.
    let mut scanner = FakeScanner {
        available: true,
        busy: false,
        hits: Vec::new(),
        err: None,
        calls: Vec::new(),
    };
    let ev_fail = CoreEvent::from_tunnel_check(&failed_payload, 0);
    let r1 = orch
        .handle_event(&ev_fail, &mut store, &mut dir, &mut scanner, &mut runtime)
        .expect("fail 1 no hits");
    assert!(!r1.reactions[0].swapped);
    assert_eq!(r1.reactions[0].watch_status.state, WatchState::Degraded);
    assert!(!r1.reactions[0].watch_status.awaiting_next_event);
    assert_eq!(scanner.calls.len(), 1);
    assert_eq!(dir.swaps.len(), 0);

    // 2. Второй `tunnel.check` failed до recovered (at_unix=0): находит узел -> 1 замена.
    scanner.hits = vec![Hit {
        awg: None,
        endpoint: "162.159.193.10:2408".to_owned(),
        handshake_ms: 15,
        ping_ms: 20,
        colo: "FRA".to_owned(),
        loc: "DE".to_owned(),
        warp: "on".to_owned(),
        tg_ok: true,
    }];
    let r2 = orch
        .handle_event(&ev_fail, &mut store, &mut dir, &mut scanner, &mut runtime)
        .expect("fail 2 swap 1");
    assert!(r2.reactions[0].swapped);
    assert!(!r2.reactions[0].watch_status.awaiting_next_event);
    assert_eq!(scanner.calls.len(), 2);
    assert_eq!(dir.swaps.len(), 1);
    assert_eq!(dir.swaps[0].2, "162.159.193.10:2408");

    // 3. Третий `tunnel.check` failed до recovered (новый узел тоже не ожил): ещё ровно 1 замена.
    scanner.hits[0].endpoint = "162.159.193.20:2408".to_owned();
    let r3 = orch
        .handle_event(&ev_fail, &mut store, &mut dir, &mut scanner, &mut runtime)
        .expect("fail 3 swap 2");
    assert!(r3.reactions[0].swapped);
    assert_eq!(scanner.calls.len(), 3);
    assert_eq!(dir.swaps.len(), 2);
    assert_eq!(dir.swaps[1].2, "162.159.193.20:2408");

    // 4. `tunnel.check` recovered: обновляет память без записи на флеш; повторный recovered идемпотентен.
    let writes_before = store.backend().writes;
    let ev_rec = CoreEvent::from_tunnel_check(&recovered_payload, 0);
    let r4 = orch
        .handle_event(&ev_rec, &mut store, &mut dir, &mut scanner, &mut runtime)
        .expect("recovered 1");
    assert_eq!(r4.reactions[0].watch_status.state, WatchState::Ok);
    assert_eq!(store.backend().writes, writes_before);
    assert_eq!(orch.stats().get("pw").unwrap().checks_ok, 1);

    let r5 = orch
        .handle_event(&ev_rec, &mut store, &mut dir, &mut scanner, &mut runtime)
        .expect("recovered 2 idempotent");
    assert_eq!(r5.reactions[0].watch_status.state, WatchState::Ok);
    assert_eq!(store.backend().writes, writes_before);
    assert_eq!(orch.stats().get("pw").unwrap().checks_ok, 1);
}
