//! Тесты P2 для сканера (`scanner`), адаптивного подбора маски, `find-junk`
//! и событийного автопилота (`autopilot`): B20–B25, B28–B36, B46–B52.

mod support;

use std::collections::BTreeMap;

use awgm_mod_freevpn::autopilot::{
    AutopilotEngine, AutopilotReaction, PingCheckEvent, WatchState, WarpSwapScanner,
    evaluate_trace, parse_trace,
};
use awgm_mod_freevpn::error::FreeVpnError;
use awgm_mod_freevpn::proton::{ProtonAccount, ProtonSecrets, ProtonServer, ProtonSource};
use awgm_mod_freevpn::scanner::{
    ADAPTIVE_CANDIDATES, EngineEvent, FindJunkApplyRequest, FindJunkCoordinator, FindJunkRequest,
    Hit, JunkAttempt, LimitedStderr, MAX_ENGINE_LINE_BYTES, MAX_ENGINE_STDERR_BYTES,
    ScanCoordinator, ScanRequest, adaptive_budget_ms, build_sample_endpoints, build_scan_params,
    find_junk_deadline_ms, normalize_find_junk_request, parse_engine_event_line,
    resolve_scan_iface, run_adaptive_search, sample_subnet_coverage, select_manual_scan_account,
    sort_hits,
};
use awgm_mod_freevpn::store::{PendingOpKind, PendingTunnelOp};
use support::{MemoryDataBackend, TestStore};
use awgm_mod_freevpn::warp::{
    AwgParams, Filters, FreeVpnConfig, ObfuscationSource, PendingOpOutcome, Profile, ProfileMode,
    Protocol, ProviderKind, SwapOptions, TargetMode, TokenOrigin, TunnelAccount, TunnelDirectory,
    TunnelKeyRef, TunnelRef, WARP_PEER_PUBLIC_KEY, WarpAccount, keypair_from_secret_bytes,
    normalize_filters,
};

fn make_warp_account(tag: u8) -> WarpAccount {
    let mut secret = [tag; 32];
    secret[0] = tag.wrapping_add(3);
    let (priv_k, pub_k) = keypair_from_secret_bytes(secret);
    WarpAccount {
        id: format!("acc-{tag}"),
        token: format!("tok-secret-{tag}"),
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
        license: String::new(),
        created_at_unix: 1_700_000_000,
        token_origin: TokenOrigin::Official,
        api_route: None,
    }
}

#[derive(Default)]
struct FakeDir {
    tunnels: BTreeMap<String, TunnelRef>,
    extra_keys: Vec<TunnelKeyRef>,
    swaps: Vec<(TargetMode, String, String, SwapOptions)>,
    renames: Vec<(TargetMode, String, String)>,
    swap_error: Option<String>,
    swap_definite_error: Option<String>,
    get_unavailable_error: Option<String>,
    apply_on_ambiguous_swap: bool,
    stop_after_get_count: Option<usize>,
    protect_after_get_count: Option<usize>,
    drift_endpoint_after_get_count: Option<(usize, String)>,
    get_calls: std::cell::Cell<usize>,
}

impl FakeDir {
    fn add(&mut self, t: TunnelRef) {
        self.tunnels.insert(t.id.clone(), t);
    }
}

impl TunnelDirectory for FakeDir {
    fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
        Ok(self.tunnels.values().cloned().collect())
    }

    fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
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
        let count = self.get_calls.get() + 1;
        self.get_calls.set(count);
        if let Some(msg) = &self.get_unavailable_error {
            return Err(FreeVpnError::TunnelsUnavailable(msg.clone()));
        }
        let mut t = self
            .tunnels
            .get(id)
            .filter(|t| t.mode == mode)
            .cloned()
            .ok_or_else(|| FreeVpnError::InvalidInput(format!("туннель {id} не найден")))?;
        if let Some(limit) = self.stop_after_get_count
            && count >= limit
        {
            t.running = false;
        }
        if let Some(limit) = self.protect_after_get_count
            && count >= limit
        {
            t.protected = true;
        }
        if let Some((limit, ep)) = &self.drift_endpoint_after_get_count
            && count >= *limit
        {
            t.endpoint = ep.clone();
        }
        Ok(t)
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
        if let Some(msg) = &self.swap_error {
            if self.apply_on_ambiguous_swap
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

struct FakeSwapScanner {
    available: bool,
    busy: bool,
    hits: Vec<Hit>,
    err: Option<String>,
    calls: Vec<(String, String)>, // (public_key, scan_iface)
}

impl Default for FakeSwapScanner {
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

impl WarpSwapScanner for FakeSwapScanner {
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

// B20, B21, B22: валидация скана, stdin JSON, лимиты 1 MiB / 2 KiB, fallback к единственному незащищённому туннелю.
#[test]
fn b20_b21_b22_scan_params_limits_and_key_fallback() {
    let acct = make_warp_account(1);
    let mut dir = FakeDir::default();
    dir.add(TunnelRef {
        mode: TargetMode::Kernel,
        id: "t1".to_owned(),
        name: "WARP".to_owned(),
        iface: "awg0".to_owned(),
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

    // Единственный незащищённый туннель — ключ допускается для ручного скана (B20).
    let picked = select_manual_scan_account(Some(&acct), &[], &dir).expect("single tunnel fallback");
    assert_eq!(picked.public_key, acct.public_key);

    // Если туннель защищён — отказ 409 key_in_use (B18, B21).
    dir.tunnels.get_mut("t1").unwrap().protected = true;
    assert_eq!(
        select_manual_scan_account(Some(&acct), &[], &dir)
            .expect_err("protected blocks scan")
            .code(),
        "freevpn.key_in_use"
    );

    // B20: выбор интерфейса маршрута.
    assert_eq!(resolve_scan_iface("ppp0", "eth3", "eth2"), "ppp0");
    assert_eq!(resolve_scan_iface("bad;cmd", "eth3", "eth2"), "eth3");
    assert_eq!(resolve_scan_iface("", "", "eth2"), "eth2");

    // B22: private_key попадает в stdin JSON, но скрыт в Debug.
    let params = build_scan_params(
        &ScanRequest {
            endpoints: vec!["162.159.192.1:2408".to_owned()],
            max_hits: 5,
            ..ScanRequest::default()
        },
        &acct,
        &AwgParams::default(),
        "eth3",
        "eth2",
        &[],
        1,
    )
    .expect("params");
    assert_eq!(params.ifname, "eth3");
    assert_eq!(params.reserved, [0, 0, 0]);
    assert!(!format!("{params:?}").contains(&acct.private_key));
    let stdin_json = serde_json::to_string(&params).expect("json");
    assert!(stdin_json.contains(&acct.private_key));

    // B21: неверный endpoint → 400.
    assert_eq!(
        build_scan_params(
            &ScanRequest {
                endpoints: vec!["bad.host:2408".to_owned()],
                ..ScanRequest::default()
            },
            &acct,
            &AwgParams::default(),
            "",
            "",
            &[],
            1
        )
        .expect_err("bad ep")
        .http_status(),
        400
    );

    // B22: строка JSONL > 1 MiB даёт ошибку; stderr ограничен 2 KiB.
    let huge = format!("{{\"type\":\"progress\",\"message\":\"{}\"}}", "x".repeat(MAX_ENGINE_LINE_BYTES));
    assert!(parse_engine_event_line(&huge).is_err());
    let valid_line = r#"{"type":"hit","endpoint":"162.159.192.5:2408","ping_ms":22,"colo":"HEL","loc":"FI","warp":"on"}"#;
    let ev = parse_engine_event_line(valid_line).unwrap().unwrap();
    assert_eq!(ev.kind, "hit");
    assert_eq!(ev.ping_ms, 22);

    let mut stderr = LimitedStderr::default();
    stderr.push(&vec![b'e'; 4096]);
    assert_eq!(stderr.len(), MAX_ENGINE_STDERR_BYTES);
}

// B21, B23, B24, B25: занятость, отмена, устаревшие ответы чужого run_id, дедупликация, ping_ms=0 в конец, trim.
#[test]
fn b21_b23_b24_b25_scan_coordinator_stale_runs_sorting_and_stop() {
    let mut coord = ScanCoordinator::new();

    // Недоступный бинарь → 503.
    assert_eq!(
        coord
            .start(false, false, 3, "pub".to_owned(), 100)
            .expect_err("503")
            .http_status(),
        503
    );

    let run1 = coord
        .start(true, false, 2, "pub1".to_owned(), 100)
        .expect("run1");
    // Повторный запуск пока идёт → 409 scanner_busy.
    assert_eq!(
        coord
            .start(true, false, 2, "pub1".to_owned(), 101)
            .expect_err("busy")
            .code(),
        "freevpn.scanner_busy"
    );

    // Подаём 4 находки (включая дубль и ping_ms == 0).
    let hits = [
        EngineEvent {
            kind: "hit".to_owned(),
            endpoint: "162.159.192.1:2408".to_owned(),
            ping_ms: 0,
            handshake_ms: 10,
            colo: "HEL".to_owned(),
            ..EngineEvent::default()
        },
        EngineEvent {
            kind: "hit".to_owned(),
            endpoint: "162.159.192.2:2408".to_owned(),
            ping_ms: 40,
            handshake_ms: 15,
            colo: "FRA".to_owned(),
            ..EngineEvent::default()
        },
        EngineEvent {
            kind: "hit".to_owned(),
            endpoint: "162.159.192.2:2408".to_owned(),
            ping_ms: 18,
            handshake_ms: 12,
            colo: "FRA".to_owned(),
            ..EngineEvent::default()
        },
        EngineEvent {
            kind: "hit".to_owned(),
            endpoint: "162.159.192.3:2408".to_owned(),
            ping_ms: 25,
            handshake_ms: 14,
            colo: "AMS".to_owned(),
            ..EngineEvent::default()
        },
    ];
    for ev in &hits {
        assert!(coord.on_event(run1, ev, None));
    }
    // Обрезано до max_hits=2, дубль обновлён лучшим пингом 18, запись с ping_ms=0 вытеснена.
    assert_eq!(coord.status().hits.len(), 2);
    assert_eq!(coord.status().hits[0].endpoint, "162.159.192.2:2408");
    assert_eq!(coord.status().hits[0].ping_ms, 18);
    assert_eq!(coord.status().hits[1].endpoint, "162.159.192.3:2408");

    // Остановка сохраняет собранные результаты и идемпотентна (B25).
    coord.stop(110);
    assert!(!coord.is_running());
    assert!(coord.status().aborted);
    assert_eq!(coord.status().hits.len(), 2);
    assert!(coord.active_scan_key().is_none());
    coord.stop(111); // повторный вызов без ошибки

    // Новый запуск run2: поздний ответ от run1 отбрасывается!
    let run2 = coord
        .start(true, false, 5, "pub2".to_owned(), 120)
        .expect("run2");
    assert!(run2 > run1);
    let stale_ev = EngineEvent {
        kind: "hit".to_owned(),
        endpoint: "162.159.195.9:2408".to_owned(),
        ping_ms: 5,
        ..EngineEvent::default()
    };
    assert!(!coord.on_event(run1, &stale_ev, None));
    assert!(coord.status().hits.is_empty());

    // Завершение освобождает слот (B23).
    assert!(coord.finish(run2, None, false, 130));
    assert!(!coord.is_running());

    // Проверка sort_hits напрямую: ping_ms == 0 всегда в конце.
    let mut list = vec![
        Hit {
            awg: None,
            endpoint: "a".to_owned(),
            handshake_ms: 5,
            ping_ms: 0,
            colo: String::new(),
            loc: String::new(),
            warp: String::new(),
            tg_ok: false,
        },
        Hit {
            awg: None,
            endpoint: "b".to_owned(),
            handshake_ms: 20,
            ping_ms: 30,
            colo: String::new(),
            loc: String::new(),
            warp: String::new(),
            tg_ok: false,
        },
        Hit {
            awg: None,
            endpoint: "c".to_owned(),
            handshake_ms: 10,
            ping_ms: 30,
            colo: String::new(),
            loc: String::new(),
            warp: String::new(),
            tg_ok: false,
        },
    ];
    sort_hits(&mut list);
    assert_eq!(list[0].endpoint, "c");
    assert_eq!(list[1].endpoint, "b");
    assert_eq!(list[2].endpoint, "a");
}

// B28, B29, B30: адаптивный подбор маски (выкл/wg/nested, текущая работает, альтернатива побеждает,
// все заблокированы, бюджет истёк, ошибка сканера, отмена).
#[test]
fn b28_b29_b30_adaptive_mask_selection_matrix() {
    // B28: границы нормализации adaptive.
    assert_eq!(
        normalize_filters(Filters {
            adaptive: true,
            search_seconds: 0,
            ..Filters::default()
        })
        .search_seconds,
        30
    );
    assert_eq!(
        normalize_filters(Filters {
            adaptive: true,
            search_seconds: 1,
            ..Filters::default()
        })
        .search_seconds,
        12
    );
    assert_eq!(
        normalize_filters(Filters {
            adaptive: true,
            search_seconds: 999,
            ..Filters::default()
        })
        .search_seconds,
        120
    );
    assert_eq!(
        normalize_filters(Filters {
            protocol: Protocol::Wg,
            adaptive: true,
            search_seconds: 60,
            ..Filters::default()
        })
        .search_seconds,
        0
    );
    assert_eq!(
        adaptive_budget_ms(
            &Filters {
                adaptive: true,
                ..Filters::default()
            },
            true
        ),
        0
    );

    let base_awg = AwgParams {
        timing_jitter: true,
        content_padding: "10-100".to_owned(),
        random_trailers: true,
        disable_cookies: true,
        ..AwgParams::default()
    };
    let f_on = Filters {
        protocol: Protocol::Awg,
        adaptive: true,
        search_seconds: 30,
        ..Filters::default()
    };

    // 1. Текущая маска даёт попадание → альтернативы не перебираются (B29).
    let res = run_adaptive_search(&f_on, &base_awg, 120_000, 1500, false, 1, |_trial| {
        Ok((
            vec![Hit {
                awg: None,
                endpoint: "162.159.192.1:2408".to_owned(),
                handshake_ms: 10,
                ping_ms: 20,
                colo: "HEL".to_owned(),
                loc: "FI".to_owned(),
                warp: "on".to_owned(),
                tg_ok: false,
            }],
            500,
            false,
        ))
    })
    .expect("ok");
    assert_eq!(res.trials_run, 1);
    assert!(res.hits[0].awg.is_none());

    // 2. Текущая маска пуста → вторая альтернатива побеждает и сохраняет флаги AWG 3.0/3.1 (B29).
    let mut call = 0usize;
    let res = run_adaptive_search(&f_on, &base_awg, 120_000, 1500, false, 1, |_trial| {
        call += 1;
        if call == 3 {
            Ok((
                vec![Hit {
                    awg: None,
                    endpoint: "162.159.192.7:2408".to_owned(),
                    handshake_ms: 11,
                    ping_ms: 25,
                    colo: "FRA".to_owned(),
                    loc: "DE".to_owned(),
                    warp: "on".to_owned(),
                    tg_ok: false,
                }],
                1000,
                false,
            ))
        } else {
            Ok((Vec::new(), 1000, false))
        }
    })
    .expect("ok");
    assert_eq!(res.trials_run, 3);
    let won = res.hits[0].awg.as_ref().expect("победившая маска прикреплена");
    assert!(won.timing_jitter);
    assert_eq!(won.content_padding, "10-100");
    assert!(won.random_trailers);
    assert!(won.disable_cookies);

    // 3. Все альтернативы пусты → перебирает все в пределах бюджета без ошибки (B29, B30).
    let res = run_adaptive_search(&f_on, &base_awg, 120_000, 1500, false, 1, |_| {
        Ok((Vec::new(), 500, false))
    })
    .expect("ok");
    assert_eq!(res.trials_run, 1 + ADAPTIVE_CANDIDATES.len());
    assert!(res.hits.is_empty());
    assert!(!res.aborted);

    // 4. Исчерпание бюджета завершает поиск без ошибки (B30).
    let res = run_adaptive_search(&f_on, &base_awg, 120_000, 1500, false, 1, |_| {
        Ok((Vec::new(), 20_000, false))
    })
    .expect("budget ok");
    assert_eq!(res.trials_run, 3); // 0-я + 2 альтернативы (30s - 20s = 10s, затем 0)
    assert!(!res.aborted);

    // 5. Ошибка сканера на текущей маске прекращает поиск без альтернатив (B30).
    let mut err_calls = 0;
    let err = run_adaptive_search(&f_on, &base_awg, 120_000, 1500, false, 1, |_| {
        err_calls += 1;
        Err(FreeVpnError::Upstream("engine crashed".to_owned()))
    })
    .expect_err("engine err");
    assert_eq!(err.http_status(), 502);
    assert_eq!(err_calls, 1);

    // 6. Отмена родительского контекста останавливает поиск немедленно (B30).
    let mut c_calls = 0;
    let res = run_adaptive_search(&f_on, &base_awg, 120_000, 1500, false, 1, |_| {
        c_calls += 1;
        Ok((Vec::new(), 100, c_calls == 2))
    })
    .expect("cancel");
    assert_eq!(c_calls, 2);
    assert!(res.aborted);
}

// B31–B36: find-junk выборка, incomplete не ранжируется, досрочный порог, stop, узкий apply и run_id.
#[test]
fn b31_to_b36_find_junk_lifecycle_and_transactional_apply() {
    let norm = normalize_find_junk_request(FindJunkRequest {
        i1_profile: "quic".to_owned(),
        domains: "ya.ru, vk.com".to_owned(),
        max_attempts: 99,
        threshold_pct: 10,
        per_subnet: 9,
        ..FindJunkRequest::default()
    })
    .expect("norm");
    assert_eq!(norm.i1_profile, "quic_initial");
    assert_eq!(norm.host_preset, "custom");
    assert_eq!(norm.max_attempts, 30);
    assert_eq!(norm.threshold_pct, 50);
    assert_eq!(norm.per_subnet, 5);

    // Outer WARP выбирает по 1 адресу из каждой из 15 подсетей и расширяет дедлайн (B31).
    let outer_sample = build_sample_endpoints(3, true, 42);
    assert_eq!(outer_sample.len(), 15);
    assert_eq!(sample_subnet_coverage(&outer_sample).len(), 15);
    assert!(find_junk_deadline_ms(15, true) > find_junk_deadline_ms(15, false));

    let mut fj = FindJunkCoordinator::new();
    let (run1, _) = fj
        .start(
            FindJunkRequest {
                i1_profile: "quic_initial".to_owned(),
                threshold_pct: 80,
                ..FindJunkRequest::default()
            },
            true,
            false,
            true,
            "eth3".to_owned(),
            100,
        )
        .expect("start");
    assert_eq!(fj.pinned_scan_interface(), "eth3");

    // Незавершённая попытка (scanned < total) не участвует в best (B33).
    let stop1 = fj.record_attempt(
        run1,
        JunkAttempt {
            attempt: 1,
            awg: AwgParams {
                jc: 5,
                jmin: 20,
                jmax: 60,
                ..AwgParams::default()
            },
            profile: "quic_initial".to_owned(),
            domain: "ya.ru".to_owned(),
            working: 10,
            scanned: 5,
            total: 10,
            pct: 0,
            avg_ping_ms: 20,
            duration_ms: 1000,
            incomplete: false,
            good_enough: false,
        },
    );
    assert!(!stop1);
    assert!(fj.status().best.is_none());
    assert!(fj.status().attempts[0].incomplete);

    // Попытка с 0 рабочих не попадает в best (B36).
    let stop2 = fj.record_attempt(
        run1,
        JunkAttempt {
            attempt: 2,
            awg: AwgParams {
                jc: 4,
                jmin: 15,
                jmax: 55,
                ..AwgParams::default()
            },
            profile: "dns".to_owned(),
            domain: String::new(),
            working: 0,
            scanned: 10,
            total: 10,
            pct: 0,
            avg_ping_ms: 0,
            duration_ms: 1000,
            incomplete: false,
            good_enough: false,
        },
    );
    assert!(!stop2);
    assert!(fj.status().best.is_none());

    // Завершённая рабочая попытка достигает порога 80% → сигнал досрочного завершения (B33).
    let stop3 = fj.record_attempt(
        run1,
        JunkAttempt {
            attempt: 3,
            awg: AwgParams {
                jc: 6,
                jmin: 30,
                jmax: 90,
                i1: "<b 0xc000000001><r 24>".to_owned(),
                ..AwgParams::default()
            },
            profile: "quic_initial".to_owned(),
            domain: "vk.com".to_owned(),
            working: 9,
            scanned: 10,
            total: 10,
            pct: 0,
            avg_ping_ms: 28,
            duration_ms: 1500,
            incomplete: false,
            good_enough: false,
        },
    );
    assert!(stop3);
    assert_eq!(fj.status().best.as_ref().unwrap().attempt, 3);

    // B36: apply во время работы отклоняется с 409 scanner_busy.
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    assert_eq!(
        store
            .try_update(|d| {
                fj.apply(
                    &FindJunkApplyRequest {
                        run_id: run1,
                        ..FindJunkApplyRequest::default()
                    },
                    d,
                )
            })
            .expect_err("running")
            .code(),
        "freevpn.scanner_busy"
    );

    // B34: stop сохраняет best и run_id.
    fj.stop(120);
    assert!(!fj.is_running());
    assert_eq!(fj.status().best.as_ref().unwrap().attempt, 3);

    // B36: несовпадение run_id → 409 run_id_mismatch.
    assert_eq!(
        store
            .try_update(|d| {
                fj.apply(
                    &FindJunkApplyRequest {
                        run_id: run1 + 99,
                        ..FindJunkApplyRequest::default()
                    },
                    d,
                )
            })
            .expect_err("mismatch")
            .code(),
        "freevpn.run_id_mismatch"
    );

    // B35/B36: узкое обновление config.awg с откатом при сбое диска и сохранением остальных полей config.
    store
        .update(|d| {
            d.config.scan_interface = "ppp0".to_owned();
            d.config.auto_rename = false;
        })
        .expect("seed cfg");
    store.backend_mut().fail_next_save = Some("disk err".to_owned());
    assert_eq!(
        store
            .try_update(|d| {
                fj.apply(
                    &FindJunkApplyRequest {
                        run_id: run1,
                        attempt: 3,
                        timing_jitter: Some(true),
                        content_padding: Some("12-64".to_owned()),
                        random_trailers: Some(true),
                        disable_cookies: Some(true),
                    },
                    d,
                )
            })
            .expect_err("disk err")
            .http_status(),
        500
    );
    assert!(!store.data().config.awg.timing_jitter);
    assert!(!fj.status().applied);

    let (applied, applied_attempt) = store
        .try_update(|d| {
            fj.apply(
                &FindJunkApplyRequest {
                    run_id: run1,
                    attempt: 3,
                    timing_jitter: Some(true),
                    content_padding: Some("12-64".to_owned()),
                    random_trailers: Some(true),
                    disable_cookies: Some(true),
                },
                d,
            )
        })
        .expect("apply ok");
    fj.mark_applied(applied_attempt);
    assert_eq!(applied.jc, 6);
    assert!(applied.timing_jitter);
    assert_eq!(applied.content_padding, "12-64");
    assert!(applied.random_trailers);
    assert!(applied.disable_cookies);
    assert_eq!(store.data().config.scan_interface, "ppp0");
    assert!(!store.data().config.auto_rename);
}

// B46, B49, B50, B51, B52: событийный автопилот PingCheck — одна замена на один провал без таймеров,
// восстановление без переименования и без записи на флеш, защищённые/чужие/WAN-down/конфликт ключа.
#[test]
fn b46_b49_to_b52_event_driven_autopilot_warp_and_proton() {
    let primary = make_warp_account(70);
    let tun_acct = make_warp_account(71);

    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    store
        .update(|d| {
            d.account = Some(primary.clone());
            d.owned = vec!["t-warp".to_owned(), "t-proton".to_owned()];
            d.tunnel_accounts.push(TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-warp".to_owned(),
                account: tun_acct.clone(),
            });
            d.proton = Some(ProtonAccount {
                source: ProtonSource::Custom,
                public_key: "proton-pub-1".to_owned(),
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
                        name: "JP-FREE#2".to_owned(),
                        country: "JP".to_owned(),
                        city: "Tokyo".to_owned(),
                        load: 10,
                        endpoint: "203.0.113.20:51820".to_owned(),
                        public_key: "peer-key-2".to_owned(),
                        ping_ms: 25,
                    },
                ],
                servers_at_unix: 100,
                secrets: {
                    let mut secrets = ProtonSecrets::default();
                    secrets.private_key = "priv-secret".to_owned();
                    secrets
                },
            });
            d.config = FreeVpnConfig {
                profile_mode: ProfileMode::Multi,
                scan_interface: "awg0".to_owned(), // совпадает с самим туннелем — должен переключиться на WAN!
                auto_rename: true,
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
                        filters: Filters {
                            allowed_countries: vec!["NL".to_owned(), "JP".to_owned()],
                            ..Filters::default()
                        },
                        provider: ProviderKind::Proton,
                    },
                ],
                ..FreeVpnConfig::default()
            };
        })
        .expect("seed");

    let mut dir = FakeDir::default();
    dir.add(TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-warp".to_owned(),
        name: "WARP HEL".to_owned(),
        iface: "awg0".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: tun_acct.public_key.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    dir.add(TunnelRef {
        mode: TargetMode::Native,
        id: "t-proton".to_owned(),
        name: "ProtonVPN".to_owned(),
        iface: "nwg2".to_owned(),
        endpoint: "203.0.113.10:51820".to_owned(),
        address_v4: "10.2.0.2".to_owned(),
        local_public_key: "proton-pub-1".to_owned(),
        peer_public_key: "peer-key-1".to_owned(),
        is_warp: false,
        is_proton: true,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });

    let mut engine = AutopilotEngine::from_data(store.data());
    assert!(engine.subscriptions().contains("t-warp"));
    assert!(engine.subscriptions().contains("t-proton"));

    let mut scanner = FakeSwapScanner::default();

    // 1. B51: при WAN down замена не выполняется.
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "timeout".to_owned(),
            at_unix: 1000,
        },
        false,
        "eth2",
    );
    assert_eq!(r[0].watch_status.state, WatchState::WanDown);
    assert!(dir.swaps.is_empty());

    // 2. B49/B51: одно событие отказа WARP → ровно одна замена, скан идёт через WAN (eth2), а не awg0!
    let won_awg = AwgParams {
        signature_profile: "quic_initial".to_owned(),
        signature_host_preset: "ru_whitelist".to_owned(),
        jc: 5,
        jmin: 20,
        jmax: 60,
        ..AwgParams::default()
    };
    scanner.hits = vec![Hit {
        awg: Some(won_awg.clone()),
        endpoint: "162.159.193.7:2408".to_owned(),
        handshake_ms: 15,
        ping_ms: 24,
        colo: "FRA".to_owned(),
        loc: "DE".to_owned(),
        warp: "on".to_owned(),
        tg_ok: false,
    }];
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "pingcheck_fail".to_owned(),
            at_unix: 1010,
        },
        true,
        "eth2",
    );
    assert!(r[0].swapped);
    assert!(!r[0].watch_status.awaiting_next_event);
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(scanner.calls.len(), 1);
    assert_eq!(scanner.calls[0].0, tun_acct.public_key); // собственный ключ туннеля
    assert_eq!(scanner.calls[0].1, "eth2"); // не через сам awg0!
    assert_eq!(dir.swaps.len(), 1);
    assert_eq!(dir.swaps[0].2, "162.159.193.7:2408");
    assert_eq!(dir.swaps[0].3.awg.as_ref(), Some(&won_awg));
    assert_eq!(dir.renames.last().unwrap().2, "WARP FRA");

    // 3. B46/B50: событие восстановления фиксирует простой в памяти без записи на флеш и без переименования.
    let writes_before = store.backend().writes;
    let renames_before = dir.renames.len();
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Recovered {
            tunnel_id: "t-warp".to_owned(),
            at_unix: 1060,
            latency_ms: 21,
        },
        true,
        "eth2",
    );
    assert_eq!(r[0].watch_status.state, WatchState::Ok);
    assert_eq!(store.backend().writes, writes_before); // флеш не тронут!
    assert_eq!(dir.renames.len(), renames_before); // здоровый туннель не переименован!
    assert_eq!(engine.stats().get("pw").unwrap().downtime_secs_total, 60);

    // 4. B49/B60: отказ Proton → одна замена на следующий сервер с обновлением и endpoint, и peer_public_key.
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-proton".to_owned(),
            reason: "pingcheck_fail".to_owned(),
            at_unix: 1100,
        },
        true,
        "eth2",
    );
    assert!(r[0].swapped);
    assert!(store.data().pending_ops.is_empty());
    let last_swap = dir.swaps.last().unwrap();
    assert_eq!(last_swap.1, "t-proton");
    assert_eq!(last_swap.2, "203.0.113.20:51820");
    assert_eq!(last_swap.3.peer_public_key.as_deref(), Some("peer-key-2"));

    // 5. B52: остановка туннеля во время скана не вызывает swap_endpoint.
    dir.stop_after_get_count = Some(dir.get_calls.get() + 2);
    let swaps_before = dir.swaps.len();
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "pingcheck_fail".to_owned(),
            at_unix: 1200,
        },
        true,
        "eth2",
    );
    assert!(!r[0].swapped);
    assert_eq!(dir.swaps.len(), swaps_before);
    assert_eq!(r[0].watch_status.state, WatchState::Degraded);
    assert!(store.data().pending_ops.is_empty());
    dir.stop_after_get_count = None;

    // 6. B51: защищённый туннель не меняется.
    dir.tunnels.get_mut("t-warp").unwrap().protected = true;
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "pingcheck_fail".to_owned(),
            at_unix: 1300,
        },
        true,
        "eth2",
    );
    assert_eq!(r[0].watch_status.state, WatchState::Protected);

    // 7. StreamReconnected сверяет подписки без синтеза новых провалов.
    let re = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::StreamReconnected,
        true,
        "eth2",
    );
    assert!(re.is_empty());

    // B49: разбор и оценка /cdn-cgi/trace.
    let tr = parse_trace("fl=123\nip=203.0.113.1\ncolo=dme\nloc=ru\nwarp=on\n");
    assert_eq!(tr.colo, "DME");
    assert_eq!(tr.loc, "RU");
    let (reason, colo_bad) = evaluate_trace(&tr, &Filters::default(), false).expect("DME blocked");
    assert!(colo_bad);
    assert!(reason.contains("DME"));
    // Для Proton warp=off и colo=DME не считаются отказом.
    assert!(evaluate_trace(&tr, &Filters::default(), true).is_none());
}

// B49, B50, B51, B52: строго одна замена на подлинный отказ без таймеров,
// подавление дубликатов и устаревших событий Failed/Recovered, StreamReconnected и ручной сброс.
#[test]
fn b49_b50_b51_duplicate_stale_events_and_single_swap_per_failure() {
    let primary = make_warp_account(80);
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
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
    dir.add(TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-warp".to_owned(),
        name: "WARP HEL".to_owned(),
        iface: "awg0".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: primary.public_key.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });

    let mut scanner = FakeSwapScanner {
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

    let mut engine = AutopilotEngine::from_data(store.data());

    // 1. Первый подлинный отказ → ровно одна замена + синхронизация имени профиля.
    let fail1 = PingCheckEvent::Failed {
        tunnel_id: "t-warp".to_owned(),
        reason: "ping_timeout".to_owned(),
        at_unix: 2000,
    };
    let prep1 = engine.prepare_event(&fail1, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(prep1.has_pending_writes());
    store
        .try_update(|d| prep1.record_pending(d))
        .expect("record pending 1");
    let out1 = prep1.execute(store.data(), &mut dir).expect("exec 1");
    assert!(out1.needs_persist());
    assert!(out1.reactions[0].swapped);
    assert!(!out1.reactions[0].watch_status.awaiting_next_event);
    store
        .update(|d| out1.commit.apply_to_data(d))
        .expect("persist swap 1");
    engine.commit_persisted(out1.commit);
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(scanner.calls.len(), 1);
    assert_eq!(dir.swaps.len(), 1);
    assert_eq!(store.data().history.len(), 1);
    assert_eq!(store.data().config.profiles[0].name, "WARP FRA");

    let checks_after_first = engine.stats().get("pw").unwrap().checks_total;
    let writes_after_first = store.backend().writes;

    // 2. Точный дубликат Failed (тот же at_unix и reason) → полностью игнорируется.
    let prep_dup = engine.prepare_event(&fail1, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(!prep_dup.has_pending_writes());
    let dup = prep_dup.execute(store.data(), &mut dir).expect("exec dup");
    assert!(!dup.needs_persist());
    assert!(!dup.reactions[0].swapped);
    engine.commit_memory(dup.commit);
    assert_eq!(scanner.calls.len(), 1);
    assert_eq!(dir.swaps.len(), 1);
    assert_eq!(engine.stats().get("pw").unwrap().checks_total, checks_after_first);
    assert_eq!(store.backend().writes, writes_after_first);

    // 3. Устаревшее (out-of-order) событие Failed с более ранним временем → игнорируется.
    let stale_fail = PingCheckEvent::Failed {
        tunnel_id: "t-warp".to_owned(),
        reason: "old_timeout".to_owned(),
        at_unix: 1995,
    };
    let prep_stale =
        engine.prepare_event(&stale_fail, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(!prep_stale.has_pending_writes());
    let out_stale = prep_stale
        .execute(store.data(), &mut dir)
        .expect("exec stale");
    assert!(!out_stale.needs_persist());
    assert!(!out_stale.reactions[0].swapped);
    engine.commit_memory(out_stale.commit);
    assert_eq!(scanner.calls.len(), 1);
    assert_eq!(dir.swaps.len(), 1);

    // 4. Повторный отказ с более новым временем ДО восстановления (`MODULES.md` §9 `tunnel.check`) →
    //    выполняет ровно 1 новую замену без блокировки до `recovered`.
    scanner.hits[0].endpoint = "162.159.193.11:2408".to_owned();
    let fail2 = PingCheckEvent::Failed {
        tunnel_id: "t-warp".to_owned(),
        reason: "still_down".to_owned(),
        at_unix: 2030,
    };
    let prep2 = engine.prepare_event(&fail2, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(prep2.has_pending_writes());
    store
        .try_update(|d| prep2.record_pending(d))
        .expect("record pending 2");
    let out2 = prep2.execute(store.data(), &mut dir).expect("exec 2");
    assert!(out2.needs_persist());
    assert!(out2.reactions[0].swapped);
    assert_eq!(out2.reactions[0].watch_status.state, WatchState::Ok);
    assert!(!out2.reactions[0].watch_status.awaiting_next_event);
    store
        .update(|d| out2.commit.apply_to_data(d))
        .expect("persist swap 2");
    engine.commit_persisted(out2.commit);
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(scanner.calls.len(), 2);
    assert_eq!(dir.swaps.len(), 2);
    assert_eq!(dir.swaps[1].2, "162.159.193.11:2408");
    assert_eq!(store.data().history.len(), 2);

    // 5. Устаревшее событие Recovered (раньше 2030) игнорируется и не сбрасывает простой!
    let stale_rec = PingCheckEvent::Recovered {
        tunnel_id: "t-warp".to_owned(),
        at_unix: 2010,
        latency_ms: 19,
    };
    let prep_sr = engine.prepare_event(&stale_rec, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(!prep_sr.has_pending_writes());
    let out_sr = prep_sr.execute(store.data(), &mut dir).expect("exec sr");
    assert!(!out_sr.needs_persist());
    engine.commit_memory(out_sr.commit);
    assert_eq!(engine.stats().get("pw").unwrap().checks_ok, 0);

    // 6. StreamReconnected не синтезирует провалов и не меняет счётчики.
    let prep_re = engine.prepare_event(
        &PingCheckEvent::StreamReconnected,
        true,
        "eth2",
        store.data(),
        &dir,
        &mut scanner,
    );
    assert!(!prep_re.has_pending_writes());
    let out_re = prep_re.execute(store.data(), &mut dir).expect("exec re");
    assert!(out_re.reactions.is_empty());
    engine.commit_memory(out_re.commit);
    assert_eq!(engine.stats().get("pw").unwrap().checks_ok, 0);

    // 7. Настоящее восстановление (2060 > 2030) фиксирует простой без записи на флеш.
    let rec = PingCheckEvent::Recovered {
        tunnel_id: "t-warp".to_owned(),
        at_unix: 2060,
        latency_ms: 22,
    };
    let prep_rec = engine.prepare_event(&rec, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(!prep_rec.has_pending_writes());
    let out_rec = prep_rec.execute(store.data(), &mut dir).expect("exec rec");
    assert!(!out_rec.needs_persist());
    assert_eq!(out_rec.reactions[0].watch_status.state, WatchState::Ok);
    assert!(!out_rec.reactions[0].watch_status.awaiting_next_event);
    engine.commit_memory(out_rec.commit);
    assert_eq!(engine.stats().get("pw").unwrap().downtime_secs_total, 60);
    let ok_count = engine.stats().get("pw").unwrap().checks_ok;

    // 8. Повторное/избыточное Recovered на уже здоровом профиле не дублирует счётчики.
    let dup_rec = PingCheckEvent::Recovered {
        tunnel_id: "t-warp".to_owned(),
        at_unix: 2070,
        latency_ms: 18,
    };
    let prep_dup_rec =
        engine.prepare_event(&dup_rec, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(!prep_dup_rec.has_pending_writes());
    let out_dup_rec = prep_dup_rec
        .execute(store.data(), &mut dir)
        .expect("exec dup rec");
    engine.commit_memory(out_dup_rec.commit);
    assert_eq!(engine.stats().get("pw").unwrap().checks_ok, ok_count);

    // 9. Новый подлинный отказ после восстановления → разрешена 1 новая замена.
    scanner.hits[0].endpoint = "162.159.193.12:2408".to_owned();
    let fail3 = PingCheckEvent::Failed {
        tunnel_id: "t-warp".to_owned(),
        reason: "new_outage".to_owned(),
        at_unix: 2100,
    };
    let prep3 = engine.prepare_event(&fail3, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(prep3.has_pending_writes());
    store
        .try_update(|d| prep3.record_pending(d))
        .expect("record pending 3");
    let out3 = prep3.execute(store.data(), &mut dir).expect("exec 3");
    assert!(out3.reactions[0].swapped);
    store
        .update(|d| out3.commit.apply_to_data(d))
        .expect("persist swap 3");
    engine.commit_persisted(out3.commit);
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(scanner.calls.len(), 3);
    assert_eq!(dir.swaps.len(), 3);
    assert_eq!(dir.swaps[2].2, "162.159.193.12:2408");

    // 10. Ручная смена пользователем (prepare_manual_swap → apply_to_data → commit_manual_swap)
    // обновляет endpoint и статистику без блокировок.
    let manual = engine.prepare_manual_swap(
        store.data(),
        TargetMode::Kernel,
        "t-warp",
        "162.159.193.99:2408",
        2150,
    );
    assert!(manual.needs_persist());
    store
        .update(|d| manual.apply_to_data(d))
        .expect("manual swap persist");
    assert!(engine.commit_manual_swap(manual));
    assert!(!engine.watch_statuses().get("pw").unwrap().awaiting_next_event);
    assert_eq!(
        engine.watch_statuses().get("pw").unwrap().endpoint,
        "162.159.193.99:2408"
    );
}

// B46, B48, B52, B62: сбой сохранения после замены, неопределённый сбой ядра (TunnelsUnavailable),
// блокировка наложения, переживание рестарта и восстановление перечитыванием без слепого повтора.
#[test]
fn b46_b48_b52_failed_persistence_and_pending_recovery_without_blind_resend() {
    let primary = make_warp_account(85);
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    store
        .update(|d| {
            d.account = Some(primary.clone());
            d.owned = vec!["t-warp".to_owned(), "t-proton".to_owned()];
            d.proton = Some(ProtonAccount {
                source: ProtonSource::Custom,
                public_key: "proton-pub-85".to_owned(),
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
                        load: 10,
                        endpoint: "203.0.113.20:51820".to_owned(),
                        public_key: "peer-key-2".to_owned(),
                        ping_ms: 20,
                    },
                ],
                servers_at_unix: 100,
                secrets: {
                    let mut s = ProtonSecrets::default();
                    s.private_key = "priv-secret-85".to_owned();
                    s
                },
            });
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
                ],
                ..FreeVpnConfig::default()
            };
        })
        .expect("seed");

    let mut dir = FakeDir::default();
    dir.add(TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-warp".to_owned(),
        name: "WARP HEL".to_owned(),
        iface: "awg0".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: primary.public_key.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    dir.add(TunnelRef {
        mode: TargetMode::Native,
        id: "t-proton".to_owned(),
        name: "ProtonVPN".to_owned(),
        iface: "nwg2".to_owned(),
        endpoint: "203.0.113.10:51820".to_owned(),
        address_v4: "10.2.0.2".to_owned(),
        local_public_key: "proton-pub-85".to_owned(),
        peer_public_key: "peer-key-1".to_owned(),
        is_warp: false,
        is_proton: true,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });

    let mut scanner = FakeSwapScanner {
        hits: vec![Hit {
            awg: None,
            endpoint: "162.159.193.55:2408".to_owned(),
            handshake_ms: 12,
            ping_ms: 21,
            colo: "AMS".to_owned(),
            loc: "NL".to_owned(),
            warp: "on".to_owned(),
            tg_ok: false,
        }],
        ..Default::default()
    };

    let mut engine = AutopilotEngine::from_data(store.data());

    // 1. Замена WARP на роутере прошла после записи маркера, но финальное сохранение отказало!
    let prep = engine.prepare_event(
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "down".to_owned(),
            at_unix: 3000,
        },
        true,
        "eth2",
        store.data(),
        &dir,
        &mut scanner,
    );
    assert!(prep.has_pending_writes());
    store
        .try_update(|d| prep.record_pending(d))
        .expect("record pending before swap");
    let out = prep.execute(store.data(), &mut dir).expect("exec warp swap");
    assert!(out.needs_persist());
    assert_eq!(dir.swaps.len(), 1);

    store.backend_mut().fail_next_save = Some("flash full".to_owned());
    let persist_err = store
        .update(|d| out.commit.apply_to_data(d))
        .expect_err("disk full");
    assert_eq!(persist_err.http_status(), 500);
    // Хранилище откатилось чисто: история на диске пуста, маркер Phase 1 остаётся на диске.
    assert!(store.data().history.is_empty());
    assert!(store.data().has_pending_op(TargetMode::Kernel, "t-warp"));

    engine.rollback_failed_persist(out.commit, &persist_err);
    assert!(engine.has_pending_for(TargetMode::Kernel, "t-warp"));
    assert!(engine.is_stats_dirty());
    assert_eq!(
        engine.watch_statuses().get("pw").unwrap().state,
        WatchState::PendingRecovery
    );

    // 2. Повторный Failed при несохранённой pending-операции НЕ запускает второй скан/swap!
    let prep_blocked = engine.prepare_event(
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "still_down".to_owned(),
            at_unix: 3010,
        },
        true,
        "eth2",
        store.data(),
        &dir,
        &mut scanner,
    );
    assert!(!prep_blocked.has_pending_writes());
    let blocked = prep_blocked
        .execute(store.data(), &mut dir)
        .expect("exec blocked");
    assert!(!blocked.reactions[0].swapped);
    assert_eq!(
        blocked.reactions[0].watch_status.state,
        WatchState::PendingRecovery
    );
    assert_eq!(scanner.calls.len(), 1);
    assert_eq!(dir.swaps.len(), 1);

    // 3. Пока ядро недоступно, prepare_recovery оставляет pending в силе (fail-closed).
    dir.get_unavailable_error = Some("core timeout".to_owned());
    let unreach = engine.prepare_recovery(store.data(), &dir);
    assert!(unreach.has_unresolved());
    assert!(!unreach.needs_persist());
    dir.get_unavailable_error = None;

    // 4. Ядро и диск доступны: recovery перечитывает роутер, видит новый endpoint,
    // дописывает историю, статистику и имя профиля БЕЗ повторного swap_endpoint!
    let rec_plan = engine.prepare_recovery(store.data(), &dir);
    assert!(!rec_plan.has_unresolved());
    assert!(rec_plan.needs_persist());
    assert_eq!(
        rec_plan.entries[0].outcome,
        PendingOpOutcome::AppliedOnRouter {
            endpoint: "162.159.193.55:2408".to_owned()
        }
    );
    store
        .update(|d| rec_plan.apply_to_data(d))
        .expect("recovery persist");
    engine.commit_recovery(rec_plan);
    assert!(store.data().pending_ops.is_empty());
    assert!(!engine.has_pending_for(TargetMode::Kernel, "t-warp"));
    assert!(!engine.is_stats_dirty());
    assert_eq!(dir.swaps.len(), 1); // повторной записи на роутер не было!
    assert_eq!(store.data().history.len(), 1);
    assert!(store.data().history[0].ok);
    assert_eq!(store.data().config.profiles[0].name, "WARP AMS");

    // 5. Неопределённый TunnelsUnavailable при смене сервера Proton: запись на роутере
    // фактически применилась, но ответ потерялся.
    dir.swap_error = Some("504 ndms_timeout".to_owned());
    dir.apply_on_ambiguous_swap = true;
    let p_prep = engine.prepare_event(
        &PingCheckEvent::Failed {
            tunnel_id: "t-proton".to_owned(),
            reason: "proton_down".to_owned(),
            at_unix: 3100,
        },
        true,
        "eth2",
        store.data(),
        &dir,
        &mut scanner,
    );
    assert!(p_prep.has_pending_writes());
    store
        .try_update(|d| p_prep.record_pending(d))
        .expect("record proton pending");
    let p_out = p_prep
        .execute(store.data(), &mut dir)
        .expect("exec proton swap");
    assert!(!p_out.reactions[0].swapped);
    assert_eq!(
        p_out.reactions[0].watch_status.state,
        WatchState::PendingRecovery
    );
    store
        .update(|d| p_out.commit.apply_to_data(d))
        .expect("persist ambiguous pending");
    engine.commit_persisted(p_out.commit);
    assert_eq!(store.data().pending_ops.len(), 1);
    assert_eq!(store.data().pending_ops[0].kind, PendingOpKind::ProtonSwap);
    dir.swap_error = None;
    dir.apply_on_ambiguous_swap = false;

    // 6. Симулируем рестарт процесса: новый движок из ModuleData видит pending_ops и блокирует swap.
    let mut restarted = AutopilotEngine::from_data(store.data());
    assert!(restarted.has_pending_for(TargetMode::Native, "t-proton"));
    let p_prep_blocked = restarted.prepare_event(
        &PingCheckEvent::Failed {
            tunnel_id: "t-proton".to_owned(),
            reason: "proton_still_down".to_owned(),
            at_unix: 3110,
        },
        true,
        "eth2",
        store.data(),
        &dir,
        &mut scanner,
    );
    assert!(!p_prep_blocked.has_pending_writes());
    let p_blocked = p_prep_blocked
        .execute(store.data(), &mut dir)
        .expect("exec proton blocked");
    assert_eq!(
        p_blocked.reactions[0].watch_status.state,
        WatchState::PendingRecovery
    );
    assert_eq!(dir.swaps.len(), 1); // ни одного нового swap!

    // 7. Восстановление после рестарта видит, что endpoint и peer_public_key уже применены на роутере.
    let p_rec = restarted.prepare_recovery(store.data(), &dir);
    assert_eq!(
        p_rec.entries[0].outcome,
        PendingOpOutcome::AppliedOnRouter {
            endpoint: "203.0.113.20:51820".to_owned()
        }
    );
    store
        .update(|d| p_rec.apply_to_data(d))
        .expect("persist proton recovery");
    restarted.commit_recovery(p_rec);
    assert!(store.data().pending_ops.is_empty());
    assert!(!restarted.has_pending_for(TargetMode::Native, "t-proton"));
    assert_eq!(
        restarted.watch_statuses().get("pp").unwrap().endpoint,
        "203.0.113.20:51820"
    );

    // 8. Проверка ветки NotApplied (таймаут, но роутер остался на старом endpoint):
    // очищает pending без слепого повтора.
    store
        .update(|d| {
            d.upsert_pending_op(PendingTunnelOp {
                kind: PendingOpKind::WarpSwap,
                target_mode: TargetMode::Kernel,
                target_id: "t-warp".to_owned(),
                profile_id: "pw".to_owned(),
                old_endpoint: "162.159.193.55:2408".to_owned(),
                target_endpoint: "162.159.193.77:2408".to_owned(),
                target_peer_public_key: String::new(),
                target_name: String::new(),
                started_at_unix: 3200,
                tunnel_applied: false,
            });
        })
        .expect("seed not-applied");
    let mut engine2 = AutopilotEngine::from_data(store.data());
    let na_plan = engine2.prepare_recovery(store.data(), &dir);
    assert_eq!(na_plan.entries[0].outcome, PendingOpOutcome::NotApplied);
    store
        .update(|d| na_plan.apply_to_data(d))
        .expect("clear not-applied");
    engine2.commit_recovery(na_plan);
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(dir.swaps.len(), 1);
}

// B42, B51, B52: владение, изоляция провайдеров, дрейф/защита во время скана,
// запрет скана через собственный WARP-интерфейс и отказ возврата на прежний эндпоинт.
#[test]
fn b51_b52_ownership_provider_scope_drift_and_self_iface_guards() {
    let primary = make_warp_account(90);
    let mut store = TestStore::open(MemoryDataBackend::default()).expect("store");
    store
        .update(|d| {
            d.account = Some(primary.clone());
            d.owned = vec!["t-warp".to_owned(), "t-native-wg".to_owned()];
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
                        id: "p-foreign".to_owned(),
                        name: "Foreign".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Kernel,
                        target_id: "t-foreign".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Warp,
                    },
                    Profile {
                        id: "p-native-wg".to_owned(),
                        name: "NativeWG".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Native,
                        target_id: "t-native-wg".to_owned(),
                        filters: Filters {
                            protocol: Protocol::Wg,
                            ..Filters::default()
                        },
                        provider: ProviderKind::Warp,
                    },
                ],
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
        endpoint: "162.159.192.1:2408".to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: primary.public_key.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    dir.add(TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-foreign".to_owned(),
        name: "Foreign".to_owned(),
        iface: "awg9".to_owned(),
        endpoint: "162.159.192.9:2408".to_owned(),
        address_v4: "172.16.0.9".to_owned(),
        local_public_key: "foreign-pub".to_owned(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    dir.add(TunnelRef {
        mode: TargetMode::Native,
        id: "t-native-wg".to_owned(),
        name: "NativeWG".to_owned(),
        iface: "nwg1".to_owned(),
        endpoint: "162.159.192.5:2408".to_owned(),
        address_v4: "172.16.0.5".to_owned(),
        local_public_key: "native-wg-other-pub".to_owned(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });

    let mut scanner = FakeSwapScanner::default();
    let mut engine = AutopilotEngine::from_data(store.data());

    // 1. Чужой туннель → NotOwned, сканер не запускается.
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-foreign".to_owned(),
            reason: "down".to_owned(),
            at_unix: 4000,
        },
        true,
        "eth2",
    );
    assert_eq!(r[0].watch_status.state, WatchState::NotOwned);
    assert!(scanner.calls.is_empty());

    // 2. Несовместимый Native + WG отклоняется ДО запуска сканера.
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-native-wg".to_owned(),
            reason: "down".to_owned(),
            at_unix: 4005,
        },
        true,
        "eth2",
    );
    assert!(!r[0].swapped);
    assert_eq!(r[0].watch_status.state, WatchState::Degraded);
    assert!(scanner.calls.is_empty());

    // 3. default_wan_iface совпадает с интерфейсом заменяемого WARP (awg0) → отказ ДО скана (B51).
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "down".to_owned(),
            at_unix: 4010,
        },
        true,
        "awg0",
    );
    assert!(!r[0].swapped);
    assert!(scanner.calls.is_empty());

    // Сбрасываем цикл восстановлением.
    run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Recovered {
            tunnel_id: "t-warp".to_owned(),
            at_unix: 4020,
            latency_ms: 15,
        },
        true,
        "eth2",
    );

    // 4. Сканер вернул только тот же сломанный эндпоинт → подмена не выполняется.
    scanner.hits = vec![Hit {
        awg: None,
        endpoint: "162.159.192.1:2408".to_owned(),
        handshake_ms: 10,
        ping_ms: 15,
        colo: "HEL".to_owned(),
        loc: "FI".to_owned(),
        warp: "on".to_owned(),
        tg_ok: false,
    }];
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "down".to_owned(),
            at_unix: 4030,
        },
        true,
        "eth2",
    );
    assert!(!r[0].swapped);
    assert_eq!(scanner.calls.len(), 1);
    assert!(dir.swaps.is_empty());

    // Сбрасываем цикл восстановлением.
    run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Recovered {
            tunnel_id: "t-warp".to_owned(),
            at_unix: 4040,
            latency_ms: 15,
        },
        true,
        "eth2",
    );

    // 5. Туннель стал защищённым во время скана → swap_endpoint НЕ вызывается!
    scanner.hits[0].endpoint = "162.159.193.77:2408".to_owned();
    dir.protect_after_get_count = Some(dir.get_calls.get() + 2);
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "down".to_owned(),
            at_unix: 4050,
        },
        true,
        "eth2",
    );
    assert!(!r[0].swapped);
    assert_eq!(scanner.calls.len(), 2);
    assert!(dir.swaps.is_empty());
    assert!(store.data().pending_ops.is_empty());
    dir.protect_after_get_count = None;

    // Сбрасываем цикл восстановлением.
    run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Recovered {
            tunnel_id: "t-warp".to_owned(),
            at_unix: 4060,
            latency_ms: 15,
        },
        true,
        "eth2",
    );

    // 6. Внешняя смена эндпоинта во время скана → swap_endpoint НЕ затирает чужое изменение!
    dir.drift_endpoint_after_get_count =
        Some((dir.get_calls.get() + 2, "162.159.195.88:2408".to_owned()));
    let r = run_event_durable(
        &mut engine,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "down".to_owned(),
            at_unix: 4070,
        },
        true,
        "eth2",
    );
    assert!(!r[0].swapped);
    assert_eq!(scanner.calls.len(), 3);
    assert!(dir.swaps.is_empty());
    assert!(store.data().pending_ops.is_empty());
    dir.drift_endpoint_after_get_count = None;

    // 7. Смена целевого туннеля профиля при reconcile_subscriptions сбрасывает статус наблюдения в Idle.
    assert_eq!(
        engine.watch_statuses().get("pw").unwrap().state,
        WatchState::Degraded
    );
    let mut cfg = store.data().config.clone();
    cfg.profiles[0].target_id = "t-native-wg".to_owned();
    engine.reconcile_subscriptions(&cfg, 4100);
    assert_eq!(
        engine.watch_statuses().get("pw").unwrap().state,
        WatchState::Idle
    );
    assert!(!engine.watch_statuses().get("pw").unwrap().awaiting_next_event);
}

// Регрессии Review 3 (автопилот):
// 1) from_data засевает last_events из history и отсекает реплей/устаревший Failed после рестарта;
// 2) prepare_manual_swap / note_manual_swap очищают pending_ops на диске и в памяти (с откатом при сбое диска);
// 3) трёхфазный prepare_event → record_pending → execute пишет маркер ДО swap_endpoint и переживает краш;
// 4) prepare_recovery на WarpCreate без tunnel_accounts сигнализирует CreateRecoveredWithoutAccount + Degraded.
#[test]
fn review3_restart_replay_manual_swap_pending_and_durable_prewrite() {
    let primary = make_warp_account(95);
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
        endpoint: "162.159.192.1:2408".to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: primary.public_key.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });

    let mut scanner = FakeSwapScanner {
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

    // --- 1. Трёхфазный краш-безопасный путь: prepare_event → record_pending → execute ---
    let engine = AutopilotEngine::from_data(store.data());
    let fail1 = PingCheckEvent::Failed {
        tunnel_id: "t-warp".to_owned(),
        reason: "ping_timeout".to_owned(),
        at_unix: 5000,
    };
    let prep1 = engine.prepare_event(&fail1, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(prep1.has_pending_writes());
    assert_eq!(prep1.pending_ops().len(), 1);
    assert_eq!(dir.swaps.len(), 0); // Фаза 1 НИКОГДА не пишет в ядро!

    // Ошибка записи маркера на диск → swap_endpoint не вызывается.
    store.backend_mut().fail_next_save = Some("ro fs".to_owned());
    let err = store
        .try_update(|d| prep1.record_pending(d))
        .expect_err("persist pending fails");
    assert_eq!(err.http_status(), 500);
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(dir.swaps.len(), 0);

    // Успешная запись маркера ДО вызова swap_endpoint.
    store
        .try_update(|d| prep1.record_pending(d))
        .expect("record pending ok");
    assert!(store.data().has_pending_op(TargetMode::Kernel, "t-warp"));
    assert_eq!(dir.swaps.len(), 0);

    // Выполняем запись на роутере (Phase 2).
    let out1 = prep1.execute(store.data(), &mut dir).expect("exec 1");
    assert!(out1.reactions[0].swapped);
    assert_eq!(dir.swaps.len(), 1);

    // Симулируем жёсткий краш ДО финального store.update(apply_to_data):
    // маркер Phase 1 остался на диске, рестарт восстанавливает AppliedOnRouter БЕЗ второго swap!
    drop(out1);
    drop(engine);

    let mut crashed = AutopilotEngine::from_data(store.data());
    assert!(crashed.has_pending_for(TargetMode::Kernel, "t-warp"));
    assert_eq!(
        crashed.watch_statuses().get("pw").unwrap().state,
        WatchState::PendingRecovery
    );
    let rec1 = crashed.prepare_recovery(store.data(), &dir);
    assert_eq!(
        rec1.entries[0].outcome,
        PendingOpOutcome::AppliedOnRouter {
            endpoint: "162.159.193.10:2408".to_owned()
        }
    );
    store
        .update(|d| rec1.apply_to_data(d))
        .expect("persist crash recovery");
    crashed.commit_recovery(rec1);
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(dir.swaps.len(), 1);
    assert_eq!(store.data().history.len(), 1);

    // --- 2. Защита от реплея / устаревшего Failed после рестарта (Finding 1) ---
    // Фиксируем ещё один полноценный swap с конкретным reason и делаем рестарт.
    scanner.hits[0].endpoint = "162.159.193.20:2408".to_owned();
    let rec_ev = PingCheckEvent::Recovered {
        tunnel_id: "t-warp".to_owned(),
        at_unix: 5050,
        latency_ms: 15,
    };
    run_event_durable(
        &mut crashed,
        &mut store,
        &mut dir,
        &mut scanner,
        &rec_ev,
        true,
        "eth2",
    );

    let fail2 = PingCheckEvent::Failed {
        tunnel_id: "t-warp".to_owned(),
        reason: "loss_100".to_owned(),
        at_unix: 5100,
    };
    let r2 = run_event_durable(
        &mut crashed,
        &mut store,
        &mut dir,
        &mut scanner,
        &fail2,
        true,
        "eth2",
    );
    assert!(r2[0].swapped);
    assert_eq!(dir.swaps.len(), 2);
    let scans_before_restart = scanner.calls.len();

    // Рестарт движка из ModuleData: точный реплей fail2 и более старый Failed отклоняются!
    let mut restarted = AutopilotEngine::from_data(store.data());
    scanner.hits[0].endpoint = "162.159.193.30:2408".to_owned();

    let prep_replay =
        restarted.prepare_event(&fail2, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(!prep_replay.has_pending_writes());
    let replay_out = prep_replay
        .execute(store.data(), &mut dir)
        .expect("exec replay");
    assert!(!replay_out.needs_persist());
    assert!(!replay_out.reactions[0].swapped);
    restarted.commit_memory(replay_out.commit);
    assert_eq!(scanner.calls.len(), scans_before_restart);
    assert_eq!(dir.swaps.len(), 2);

    let older_fail = PingCheckEvent::Failed {
        tunnel_id: "t-warp".to_owned(),
        reason: "other_old_reason".to_owned(),
        at_unix: 5090,
    };
    let prep_older =
        restarted.prepare_event(&older_fail, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(!prep_older.has_pending_writes());
    let older_out = prep_older
        .execute(store.data(), &mut dir)
        .expect("exec older");
    assert!(!older_out.needs_persist());
    assert!(!older_out.reactions[0].swapped);
    restarted.commit_memory(older_out.commit);
    assert_eq!(scanner.calls.len(), scans_before_restart);
    assert_eq!(dir.swaps.len(), 2);

    // Но подлинный новый отказ с более новым at_unix > 5100 после рестарта допускает 1 замену.
    let newer_fail = PingCheckEvent::Failed {
        tunnel_id: "t-warp".to_owned(),
        reason: "fresh_outage".to_owned(),
        at_unix: 5200,
    };
    let r_newer = run_event_durable(
        &mut restarted,
        &mut store,
        &mut dir,
        &mut scanner,
        &newer_fail,
        true,
        "eth2",
    );
    assert!(r_newer[0].swapped);
    assert_eq!(dir.swaps.len(), 3);

    // --- 3. prepare_manual_swap очищает pending_ops на диске (Finding 2) ---
    store
        .update(|d| {
            d.upsert_pending_op(PendingTunnelOp {
                kind: PendingOpKind::WarpSwap,
                target_mode: TargetMode::Kernel,
                target_id: "t-warp".to_owned(),
                profile_id: "pw".to_owned(),
                old_endpoint: "162.159.193.30:2408".to_owned(),
                target_endpoint: "162.159.193.40:2408".to_owned(),
                target_peer_public_key: String::new(),
                target_name: String::new(),
                started_at_unix: 5250,
                tunnel_applied: false,
            });
        })
        .expect("seed pending");
    let mut eng_manual = AutopilotEngine::from_data(store.data());
    assert!(eng_manual.has_pending_for(TargetMode::Kernel, "t-warp"));

    let mc = eng_manual.prepare_manual_swap(
        store.data(),
        TargetMode::Kernel,
        "t-warp",
        "162.159.194.1:2408",
        5300,
    );
    assert!(mc.needs_persist());
    // При сбое диска pending_ops не теряются ни на диске, ни в памяти.
    store.backend_mut().fail_next_save = Some("disk err".to_owned());
    assert!(store.update(|d| mc.apply_to_data(d)).is_err());
    assert!(store.data().has_pending_op(TargetMode::Kernel, "t-warp"));
    assert!(eng_manual.has_pending_for(TargetMode::Kernel, "t-warp"));

    // При успешной записи очищаются и диск, и память; следующий Failed может переключить туннель.
    store
        .update(|d| mc.apply_to_data(d))
        .expect("persist manual swap");
    assert!(eng_manual.commit_manual_swap(mc));
    assert!(store.data().pending_ops.is_empty());
    assert!(!eng_manual.has_pending_for(TargetMode::Kernel, "t-warp"));
    assert!(!eng_manual.watch_statuses().get("pw").unwrap().awaiting_next_event);

    dir.tunnels.get_mut("t-warp").unwrap().endpoint = "162.159.194.1:2408".to_owned();
    scanner.hits[0].endpoint = "162.159.194.2:2408".to_owned();
    let after_manual = run_event_durable(
        &mut eng_manual,
        &mut store,
        &mut dir,
        &mut scanner,
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "down_after_manual".to_owned(),
            at_unix: 5350,
        },
        true,
        "eth2",
    );
    assert!(after_manual[0].swapped);
    assert_eq!(dir.swaps.len(), 4);

    // --- 4. Дрейф между Phase 1 record_pending и Phase 2 execute снимает Phase 1 маркер ---
    let rec2 = PingCheckEvent::Recovered {
        tunnel_id: "t-warp".to_owned(),
        at_unix: 5400,
        latency_ms: 14,
    };
    run_event_durable(
        &mut eng_manual,
        &mut store,
        &mut dir,
        &mut scanner,
        &rec2,
        true,
        "eth2",
    );

    scanner.hits[0].endpoint = "162.159.194.3:2408".to_owned();
    let prep_drift = eng_manual.prepare_event(
        &PingCheckEvent::Failed {
            tunnel_id: "t-warp".to_owned(),
            reason: "drift_test".to_owned(),
            at_unix: 5450,
        },
        true,
        "eth2",
        store.data(),
        &dir,
        &mut scanner,
    );
    assert!(prep_drift.has_pending_writes());
    store
        .try_update(|d| prep_drift.record_pending(d))
        .expect("record drift pending");
    // Внешняя смена эндпоинта до execute: swap_endpoint не вызывается, маркер снимается чисто.
    dir.tunnels.get_mut("t-warp").unwrap().endpoint = "162.159.194.99:2408".to_owned();
    let drift_out = prep_drift
        .execute(store.data(), &mut dir)
        .expect("exec drift");
    assert!(!drift_out.reactions[0].swapped);
    assert!(drift_out.needs_persist());
    assert_eq!(dir.swaps.len(), 4);
    store
        .update(|d| drift_out.commit.apply_to_data(d))
        .expect("clear drift pending");
    eng_manual.commit_persisted(drift_out.commit);
    assert!(store.data().pending_ops.is_empty());

    // --- 5. prepare_recovery на WarpCreate без tunnel_accounts → CreateRecoveredWithoutAccount + Degraded ---
    dir.add(TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-orphan".to_owned(),
        name: "WARP Orphan".to_owned(),
        iface: "awg7".to_owned(),
        endpoint: "162.159.195.1:2408".to_owned(),
        address_v4: "172.16.0.7".to_owned(),
        local_public_key: "orphan-pub-95".to_owned(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });
    store
        .update(|d| {
            d.config.profiles.push(Profile {
                id: "p-orphan".to_owned(),
                name: "WARP Orphan".to_owned(),
                enabled: true,
                target_mode: TargetMode::Kernel,
                target_id: "t-orphan".to_owned(),
                filters: Filters::default(),
                provider: ProviderKind::Warp,
            });
            d.upsert_pending_op(PendingTunnelOp {
                kind: PendingOpKind::WarpCreate,
                target_mode: TargetMode::Kernel,
                target_id: "t-orphan".to_owned(),
                profile_id: "p-orphan".to_owned(),
                old_endpoint: String::new(),
                target_endpoint: "162.159.195.1:2408".to_owned(),
                target_peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
                target_name: "WARP Orphan".to_owned(),
                started_at_unix: 5500,
                tunnel_applied: true,
            });
        })
        .expect("seed orphan");
    let mut eng_orphan = AutopilotEngine::from_data(store.data());
    let orphan_plan = eng_orphan.prepare_recovery(store.data(), &dir);
    assert_eq!(
        orphan_plan.entries[0].outcome,
        PendingOpOutcome::CreateRecoveredWithoutAccount {
            endpoint: "162.159.195.1:2408".to_owned()
        }
    );
    store
        .update(|d| orphan_plan.apply_to_data(d))
        .expect("apply orphan recovery");
    eng_orphan.commit_recovery(orphan_plan);
    assert!(store.is_owned("t-orphan"));
    assert!(store.data().pending_ops.is_empty());
    assert_eq!(
        eng_orphan.watch_statuses().get("p-orphan").unwrap().state,
        WatchState::Degraded
    );
}

/// Полная боевая последовательность обработки события автопилота без обходов:
/// `prepare_event` → `store.try_update(record_pending)` → `execute` → `apply_to_data` → `commit`.
fn run_event_durable(
    engine: &mut AutopilotEngine,
    store: &mut TestStore<MemoryDataBackend>,
    dir: &mut FakeDir,
    scanner: &mut FakeSwapScanner,
    event: &PingCheckEvent,
    wan_up: bool,
    default_wan_iface: &str,
) -> Vec<AutopilotReaction> {
    let prepared = engine.prepare_event(
        event,
        wan_up,
        default_wan_iface,
        store.data(),
        dir,
        scanner,
    );
    if prepared.has_pending_writes() {
        store
            .try_update(|d| prepared.record_pending(d))
            .expect("record pending before tunnel write");
    }
    let outcome = prepared
        .execute(store.data(), dir)
        .expect("execute with confirmed pending marker");
    if outcome.needs_persist() {
        store
            .update(|d| outcome.commit.apply_to_data(d))
            .expect("persist autopilot outcome");
        engine.commit_persisted(outcome.commit);
    } else {
        engine.commit_memory(outcome.commit);
    }
    outcome.reactions
}

// Регрессия Review 5:
// 1) отсутствие маркера в сохранённом ModuleData отклоняет execute (409) с 0 обращений к tunnels;
// 2) устаревший/чужой или уже tunnel_applied=true маркер отклоняет execute (409) с 0 обращений
//    к tunnels и не изменяет существующий маркер;
// 3) конфликт в пакетном record_pending (2 цели на один tunnel_id в разных режимах) не оставляет
//    частично вставленных маркеров даже при прямом вызове на &mut ModuleData.
#[test]
fn review5_require_exact_persisted_marker_no_tunnel_call_and_atomic_batch_record() {
    #[derive(Default)]
    struct MultiModeDir {
        tunnels: BTreeMap<(TargetMode, String), TunnelRef>,
        get_calls: std::cell::Cell<usize>,
        swaps: Vec<(TargetMode, String, String, SwapOptions)>,
    }

    impl TunnelDirectory for MultiModeDir {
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
            self.get_calls.set(self.get_calls.get() + 1);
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
            _mode: TargetMode,
            _name: &str,
            _conf: &str,
        ) -> Result<TunnelRef, FreeVpnError> {
            Err(FreeVpnError::InvalidInput("не используется".to_owned()))
        }

        fn swap_endpoint(
            &mut self,
            mode: TargetMode,
            id: &str,
            endpoint: &str,
            opts: &SwapOptions,
        ) -> Result<(), FreeVpnError> {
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
            _mode: TargetMode,
            _id: &str,
            _new_name: &str,
        ) -> Result<(), FreeVpnError> {
            Ok(())
        }
    }

    let primary = make_warp_account(98);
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
        endpoint: "162.159.192.1:2408".to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: primary.public_key.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        running: true,
        protected: false,
        protect_reason: String::new(),
    });

    let mut scanner = FakeSwapScanner {
        hits: vec![Hit {
            awg: None,
            endpoint: "162.159.193.88:2408".to_owned(),
            handshake_ms: 10,
            ping_ms: 19,
            colo: "FRA".to_owned(),
            loc: "DE".to_owned(),
            warp: "on".to_owned(),
            tg_ok: false,
        }],
        ..Default::default()
    };

    let engine = AutopilotEngine::from_data(store.data());
    let fail = PingCheckEvent::Failed {
        tunnel_id: "t-warp".to_owned(),
        reason: "timeout".to_owned(),
        at_unix: 6000,
    };

    // 1. Отсутствующий маркер в ModuleData → 409 Conflict и 0 вызовов tunnels (ни get, ни swap, ни rename).
    let prep_missing = engine.prepare_event(&fail, true, "eth2", store.data(), &dir, &mut scanner);
    assert!(prep_missing.has_pending_writes());
    let gets_before = dir.get_calls.get();
    let missing_err = prep_missing
        .execute(store.data(), &mut dir)
        .expect_err("missing marker must be rejected");
    assert_eq!(missing_err.http_status(), 409);
    assert_eq!(missing_err.code(), "freevpn.conflict");
    assert_eq!(dir.get_calls.get(), gets_before);
    assert!(dir.swaps.is_empty());
    assert!(dir.renames.is_empty());

    // 2. Устаревший маркер (другой target_endpoint / started_at_unix) → 409, 0 вызовов tunnels, маркер не тронут.
    let prep_stale = engine.prepare_event(&fail, true, "eth2", store.data(), &dir, &mut scanner);
    let expected_op = prep_stale.pending_ops()[0].clone();
    let stale_op = PendingTunnelOp {
        target_endpoint: "162.159.199.99:2408".to_owned(),
        started_at_unix: 5999,
        ..expected_op
    };
    store
        .update(|d| d.upsert_pending_op(stale_op.clone()))
        .expect("seed stale op");
    let gets_before = dir.get_calls.get();
    let stale_err = prep_stale
        .execute(store.data(), &mut dir)
        .expect_err("stale marker must be rejected");
    assert_eq!(stale_err.http_status(), 409);
    assert_eq!(stale_err.code(), "freevpn.conflict");
    assert_eq!(dir.get_calls.get(), gets_before);
    assert!(dir.swaps.is_empty());
    assert_eq!(
        store.data().pending_op_for(TargetMode::Kernel, "t-warp"),
        Some(&stale_op)
    );

    // 3. Маркер с tunnel_applied = true (уже применён ранее, ждёт recovery) → 409 и 0 вызовов tunnels!
    store
        .update(|d| d.pending_ops.clear())
        .expect("clear for applied check");
    let prep_applied = engine.prepare_event(&fail, true, "eth2", store.data(), &dir, &mut scanner);
    let mut applied_op = prep_applied.pending_ops()[0].clone();
    applied_op.tunnel_applied = true;
    store
        .update(|d| d.upsert_pending_op(applied_op.clone()))
        .expect("seed applied op");
    let gets_before = dir.get_calls.get();
    let applied_err = prep_applied
        .execute(store.data(), &mut dir)
        .expect_err("tunnel_applied=true marker must be rejected");
    assert_eq!(applied_err.http_status(), 409);
    assert_eq!(dir.get_calls.get(), gets_before);
    assert!(dir.swaps.is_empty());
    assert_eq!(
        store.data().pending_op_for(TargetMode::Kernel, "t-warp"),
        Some(&applied_op)
    );

    // 4. Атомарный пакетный record_pending на 2 целях без частичных вставок при конфликте.
    let mut batch_store = TestStore::open(MemoryDataBackend::default()).expect("batch store");
    batch_store
        .update(|d| {
            d.account = Some(primary.clone());
            d.owned = vec!["t-shared".to_owned()];
            d.proton = Some(ProtonAccount {
                source: ProtonSource::Custom,
                public_key: "proton-pub-98".to_owned(),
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
                        load: 10,
                        endpoint: "203.0.113.20:51820".to_owned(),
                        public_key: "peer-key-2".to_owned(),
                        ping_ms: 20,
                    },
                ],
                servers_at_unix: 100,
                secrets: {
                    let mut s = ProtonSecrets::default();
                    s.private_key = "priv-secret-98".to_owned();
                    s
                },
            });
            d.config = FreeVpnConfig {
                profile_mode: ProfileMode::Multi,
                auto_rename: false,
                profiles: vec![
                    Profile {
                        id: "pw-shared".to_owned(),
                        name: "WARP Shared".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Kernel,
                        target_id: "t-shared".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Warp,
                    },
                    Profile {
                        id: "pp-shared".to_owned(),
                        name: "Proton Shared".to_owned(),
                        enabled: true,
                        target_mode: TargetMode::Native,
                        target_id: "t-shared".to_owned(),
                        filters: Filters::default(),
                        provider: ProviderKind::Proton,
                    },
                ],
                ..FreeVpnConfig::default()
            };
        })
        .expect("seed batch");

    let mut multi_dir = MultiModeDir::default();
    multi_dir.tunnels.insert(
        (TargetMode::Kernel, "t-shared".to_owned()),
        TunnelRef {
            mode: TargetMode::Kernel,
            id: "t-shared".to_owned(),
            name: "WARP Shared".to_owned(),
            iface: "awg0".to_owned(),
            endpoint: "162.159.192.1:2408".to_owned(),
            address_v4: "172.16.0.2".to_owned(),
            local_public_key: primary.public_key.clone(),
            peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
            is_warp: true,
            is_proton: false,
            running: true,
            protected: false,
            protect_reason: String::new(),
        },
    );
    multi_dir.tunnels.insert(
        (TargetMode::Native, "t-shared".to_owned()),
        TunnelRef {
            mode: TargetMode::Native,
            id: "t-shared".to_owned(),
            name: "Proton Shared".to_owned(),
            iface: "nwg2".to_owned(),
            endpoint: "203.0.113.10:51820".to_owned(),
            address_v4: "10.2.0.2".to_owned(),
            local_public_key: "proton-pub-98".to_owned(),
            peer_public_key: "peer-key-1".to_owned(),
            is_warp: false,
            is_proton: true,
            running: true,
            protected: false,
            protect_reason: String::new(),
        },
    );

    let mut batch_engine = AutopilotEngine::from_data(batch_store.data());
    let shared_fail = PingCheckEvent::Failed {
        tunnel_id: "t-shared".to_owned(),
        reason: "dual_fail".to_owned(),
        at_unix: 6100,
    };
    let batch_prep = batch_engine.prepare_event(
        &shared_fail,
        true,
        "eth2",
        batch_store.data(),
        &multi_dir,
        &mut scanner,
    );
    assert_eq!(batch_prep.pending_ops().len(), 2);

    // Прямой вызов record_pending на &mut ModuleData при конфликте по ВТОРОЙ цели:
    // первая цель НЕ должна вставиться частично!
    let mut raw_data = batch_store.data().clone();
    let existing_native = PendingTunnelOp {
        kind: PendingOpKind::ProtonSwap,
        target_mode: TargetMode::Native,
        target_id: "t-shared".to_owned(),
        profile_id: "pp-shared".to_owned(),
        old_endpoint: "203.0.113.10:51820".to_owned(),
        target_endpoint: "203.0.113.99:51820".to_owned(),
        target_peer_public_key: "peer-other".to_owned(),
        target_name: "Proton Shared".to_owned(),
        started_at_unix: 6050,
        tunnel_applied: false,
    };
    raw_data.upsert_pending_op(existing_native.clone());

    let conflict_err = batch_prep
        .record_pending(&mut raw_data)
        .expect_err("conflict on second target must abort whole batch");
    assert_eq!(conflict_err.http_status(), 409);
    assert_eq!(conflict_err.code(), "freevpn.conflict");
    assert_eq!(raw_data.pending_ops.len(), 1);
    assert!(!raw_data.has_pending_op(TargetMode::Kernel, "t-shared"));
    assert_eq!(
        raw_data.pending_op_for(TargetMode::Native, "t-shared"),
        Some(&existing_native)
    );

    // При чистом хранилище пакетный record_pending фиксирует оба маркера и execute проходит успешно.
    batch_store
        .try_update(|d| batch_prep.record_pending(d))
        .expect("record batch ok");
    assert_eq!(batch_store.data().pending_ops.len(), 2);
    let batch_out = batch_prep
        .execute(batch_store.data(), &mut multi_dir)
        .expect("execute batch ok");
    assert_eq!(batch_out.reactions.len(), 2);
    assert!(batch_out.reactions[0].swapped);
    assert!(batch_out.reactions[1].swapped);
    assert_eq!(multi_dir.get_calls.get(), 4);
    assert_eq!(multi_dir.swaps.len(), 2);
    batch_store
        .update(|d| batch_out.commit.apply_to_data(d))
        .expect("persist batch outcome");
    batch_engine.commit_persisted(batch_out.commit);
    assert!(batch_store.data().pending_ops.is_empty());
}
