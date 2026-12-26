//! Офлайн-тесты сканера WARP, адаптивной маскировки, `find-junk` и единой операции «Получить WARP».
//!
//! Без реальной сети и без внешних целей: исполнитель `awgm-warpscout` подменяется
//! локальным скриптом в `TmpDir`.

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::api::St;
use awgm_mod_freevpn::data::{DATA_SCHEMA_VERSION, ModuleData};
use awgm_mod_freevpn::fetch::FetchClient;
use awgm_mod_freevpn::get_warp::{
    GetWarpCoordinator, GetWarpRequest, GetWarpStage, GetWarpStatus, build_get_warp_filters,
    validate_get_warp_request,
};
use awgm_mod_freevpn::module::NAME;
use awgm_mod_freevpn::runtime::{
    MAX_EVENT_BODY_BYTES, bounded_find_junk_stream_event, bounded_get_warp_stream_event,
    bounded_scan_stream_event,
};
use awgm_mod_freevpn::scanner::{
    DEFAULT_PREFIXES, EngineEvent, FindJunkApplyRequest, FindJunkCoordinator, FindJunkRequest,
    FindJunkStatus, Hit, JunkAttempt, MAX_ENGINE_LINE_BYTES, ScanAccountPlan, ScanBuildContext,
    ScanCoordinator, ScanRequest, ScanStage, ScanStatus, adaptive_budget_ms, adaptive_candidate,
    adaptive_profiles_for, build_sample_endpoints, build_scan_params_for_route,
    generate_find_junk_candidate, normalize_find_junk_request,
    parse_engine_event_line, plan_auto_scan_account, plan_scan_account_for_route,
    resolve_scan_route,
};
use awgm_mod_freevpn::scanner_exec::{ProcessOutcome, ScannerRuntime, run_warpscout_process};
use awgm_mod_freevpn::warp::{
    self, AwgParams, DEFAULT_EXCLUDE_COLOS, Filters, FreeVpnConfig, Protocol, TargetMode,
    TokenOrigin, TunnelRef, WARP_PEER_PUBLIC_KEY, WarpAccount, current_unix_u32,
    normalize_awg_params, normalize_filters,
};
use awgm_proto::core::Core;
use awgm_proto::testkit::FakeCore;
use awgm_proto::tunnel::TunnelState;
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

fn sample_account(id: &str, seed: [u8; 32]) -> WarpAccount {
    let (priv_k, pub_k) = warp::keypair_from_secret_bytes(seed);
    WarpAccount {
        id: id.to_owned(),
        token: format!("tok-{id}"),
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
        created_at_unix: 100,
        token_origin: TokenOrigin::Official,
    }
}

fn sample_tunnel(
    id: &str,
    name: &str,
    iface: &str,
    local_public_key: &str,
    running: bool,
    default_route: bool,
    protected: bool,
) -> TunnelRef {
    TunnelRef {
        mode: TargetMode::Kernel,
        id: id.to_owned(),
        name: name.to_owned(),
        iface: iface.to_owned(),
        endpoint: "162.159.192.10:2408".to_owned(),
        colo: String::new(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: local_public_key.to_owned(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        owned: !protected,
        running,
        state: if running {
            TunnelState::Running
        } else {
            TunnelState::Stopped
        },
        reason: None,
        stale: false,
        default_route,
        protected,
        protect_reason: if protected {
            "чужой".to_owned()
        } else {
            String::new()
        },
    }
}

/// Исполняемый файл ставится через `install -m755`, чтобы не держать дескриптор записи
/// в процессе Rust и исключить ETXTBSY при параллельном запуске тестов.
fn write_exec(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let src = path.with_extension("src");
    std::fs::write(&src, body).unwrap();
    let status = Command::new("install")
        .arg("-m755")
        .arg(&src)
        .arg(path)
        .status()
        .expect("install -m755");
    assert!(status.success(), "install -m755 failed");
    let _ = std::fs::remove_file(&src);
}

async fn make_runtime_state(
    name: &str,
    data: ModuleData,
    warpscout_script: Option<&str>,
    kill_grace: Duration,
) -> (TmpDir, FakeCore, St) {
    let d = TmpDir::new(name);
    std::fs::create_dir(d.join("data")).unwrap();
    std::fs::write(
        d.join("data/freevpn.json"),
        serde_json::to_vec_pretty(&data).unwrap(),
    )
    .unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let core = Core::new(d.join("c.sock"), NAME.parse().unwrap());
    let store = awgm_store::load::<ModuleData>(
        d.join("data/freevpn.json"),
        DATA_SCHEMA_VERSION,
        |_| {},
    )
    .unwrap();
    let mod_dir = d.join("mod");
    if let Some(script) = warpscout_script {
        write_exec(&mod_dir.join("bin/awgm-warpscout"), script);
    }
    let scanner = ScannerRuntime::with_kill_grace(mod_dir, kill_grace);
    let st = St::with_runtime(
        store,
        core,
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(None, None),
        Arc::new(AtomicBool::new(false)),
        scanner,
    );
    (d, fake, st)
}

// B20, B22, B24: ScanParams скрывает секреты в Debug, stdin JSON без argv и окружения,
// потолок строки 1 MiB, потолок stderr 2 KiB + redaction, дедупликация/сортировка/stale run_id.
#[tokio::test]
async fn scanner_b20_b22_b24_params_stdin_json_dedup_sort_and_bounds() {
    let dir = TmpDir::new("fv-sc-b20");
    let acct = sample_account("s1", [70u8; 32]);
    let mut params = build_scan_params_for_route(
        &ScanRequest {
            endpoints: vec!["162.159.192.1:2408".into()],
            max_hits: 2,
            ..ScanRequest::default()
        },
        &acct,
        &AwgParams::default(),
        &ScanBuildContext {
            ifname: "",
            outer_warp: None,
            exclude_endpoints: &[],
            used_ipv4: &[],
            salt: 42,
            emit_rejects: false,
        },
    )
    .unwrap();
    params.preshared_key = "SUPER-SECRET-PSK".to_owned();

    // Debug не содержит private_key и preshared_key.
    let dbg = format!("{params:?}");
    assert!(!dbg.contains(&acct.private_key));
    assert!(!dbg.contains("SUPER-SECRET-PSK"));

    // 1. Проверяем пустой argv, чистое окружение и валидный JSON в stdin.
    let check_bin = dir.join("check-env.sh");
    let captured = dir.join("captured.txt");
    write_exec(
        &check_bin,
        &format!(
            "#!/bin/sh\nprintf 'ARGC=%s\\n' \"$#\" > '{}'\nprintf 'ENV_HOME=%s\\n' \"$HOME\" >> '{}'\ncat >> '{}'\nprintf '{{\"type\":\"start\",\"total\":3}}\\n'\nprintf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.1:2408\",\"handshake_ms\":20,\"ping_ms\":0,\"colo\":\"FRA\",\"loc\":\"DE\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\nprintf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.2:2408\",\"handshake_ms\":15,\"ping_ms\":45,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\nprintf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.2:2408\",\"handshake_ms\":12,\"ping_ms\":20,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\nprintf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.3:2408\",\"handshake_ms\":18,\"ping_ms\":30,\"colo\":\"ARN\",\"loc\":\"SE\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\nprintf '{{\"type\":\"done\",\"scanned\":3,\"hits\":3,\"elapsed_ms\":55}}\\n'\n",
            captured.display(),
            captured.display(),
            captured.display(),
        ),
    );
    let (_tx, mut rx) = watch::channel(false);
    let mut coord = ScanCoordinator::new();
    let run_id = coord.begin_preparing(100);
    assert!(coord.activate_prepared(run_id, acct.public_key.clone()));
    let outcome = run_warpscout_process(
        &check_bin,
        &params,
        &mut rx,
        Instant::now() + Duration::from_secs(5),
        Duration::from_millis(200),
        |ev| {
            let _ = coord.on_event(run_id, &ev, &params);
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome, ProcessOutcome::Completed);

    let cap = std::fs::read_to_string(&captured).unwrap();
    assert!(cap.starts_with("ARGC=0\nENV_HOME=\n"), "{cap}");
    let json_part = cap.split_once("ENV_HOME=\n").unwrap().1;
    let parsed: Value = serde_json::from_str(json_part).unwrap();
    assert_eq!(parsed["private_key"], acct.private_key);

    // Дедупликация + сортировка (ping_ms==0 в конце, отсечён max_hits=2).
    assert_eq!(coord.status().hits.len(), 2);
    assert_eq!(coord.status().hits[0].endpoint, "162.159.192.2:2408");
    assert_eq!(coord.status().hits[0].ping_ms, 20);
    assert_eq!(coord.status().hits[1].endpoint, "162.159.192.3:2408");

    // Устаревшее событие другого run_id отбрасывается.
    let stale = EngineEvent {
        kind: "hit".to_owned(),
        endpoint: "162.159.192.9:2408".to_owned(),
        ping_ms: 1,
        ..EngineEvent::default()
    };
    assert!(!coord.on_event(run_id + 1, &stale, &params));
    assert_eq!(coord.status().hits.len(), 2);

    // 2. Потолок строки stdout 1 MiB.
    let oversize = "a".repeat(MAX_ENGINE_LINE_BYTES + 1);
    assert!(parse_engine_event_line(&oversize).is_err());

    // 3. Ошибка процесса вычищает private_key и ограничивает stderr.
    let fail_bin = dir.join("fail-secret.sh");
    write_exec(
        &fail_bin,
        &format!(
            "#!/bin/sh\ncat >/dev/null\nprintf 'secret leak %s and %s ' '{}' 'SUPER-SECRET-PSK' >&2\nexit 2\n",
            acct.private_key
        ),
    );
    let err = run_warpscout_process(
        &fail_bin,
        &params,
        &mut rx,
        Instant::now() + Duration::from_secs(5),
        Duration::from_millis(200),
        |_| {},
    )
    .await
    .unwrap_err();
    let msg = err.to_string();
    assert!(!msg.contains(&acct.private_key), "{msg}");
    assert!(!msg.contains("SUPER-SECRET-PSK"), "{msg}");
    assert!(msg.contains("<redacted>"), "{msg}");
}

// B23, B25: отмена шлёт SIGTERM -> kill_grace -> SIGKILL, stop_scan идемпотентен
// и сохраняет найденные узлы; в scanner_exec.rs нет process_group(0) и учёта осиротевших.
#[tokio::test]
async fn scanner_b23_b25_item10_cancel_sigterm_sigkill_and_no_process_group() {
    let src = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/scanner_exec.rs"),
    )
    .unwrap();
    let code_only: String = src
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code_only.contains("process_group("),
        "awgm-warpscout должен оставаться в группе процессов модуля"
    );
    assert!(
        !code_only.contains("cleanup_orphans"),
        "свой учёт осиротевших процессов запрещён"
    );

    let acct = sample_account("s-stop", [71u8; 32]);
    let data = ModuleData {
        account: Some(acct),
        ..ModuleData::default()
    };

    // Скрипт выдаёт 1 hit, игнорирует SIGTERM и ждёт SIGKILL -> должен завершиться по kill_grace.
    let (_d, fake, st) = make_runtime_state(
        "fv-sc-stop",
        data,
        Some(
            "#!/bin/sh\ntrap '' TERM\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":10}\\n'\nprintf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.8:2408\",\"handshake_ms\":18,\"ping_ms\":25,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\nexec sleep 60\n",
        ),
        Duration::from_millis(150),
    )
    .await;
    fake.rule("GET", "/tunnels", 200, json!([]));

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    fake.on("POST", "/events", move |r| {
        let _ = ev_tx.send(r.body.clone());
    });
    st.set_viewers(true);

    let started = st
        .scanner()
        .start_scan(
            st.clone(),
            ScanRequest {
                endpoints: vec!["162.159.192.8:2408".into()],
                ..ScanRequest::default()
            },
            10,
            1000,
        )
        .await
        .unwrap();
    assert!(started.running);

    // Ждём появления hit через поток без sleep/polling.
    loop {
        let ev = ev_rx.recv().await.unwrap();
        if ev.get("stream").is_some()
            && ev["data"]["hits"].as_array().is_some_and(|a| !a.is_empty())
        {
            break;
        }
    }

    // Конкурентный запуск отклонён 409 scanner_busy.
    let busy_err = st
        .scanner()
        .start_scan(st.clone(), ScanRequest::default(), 11, 1001)
        .await
        .unwrap_err();
    assert_eq!(busy_err.code(), "freevpn.scanner_busy");

    // Остановка прерывает процесс (SIGTERM -> SIGKILL) в пределах kill_grace и сохраняет найденный узел.
    // При удалении SIGKILL скрипт `trap '' TERM; exec sleep 60` зависнет и тайм-аут 3с покраснеет.
    let stopped = tokio::time::timeout(Duration::from_secs(3), st.scanner().stop_scan())
        .await
        .expect("stop_scan обязан добить игнорирующий SIGTERM процесс через SIGKILL");
    assert!(!stopped.running);
    assert_eq!(stopped.stage, ScanStage::Cancelled);
    assert!(stopped.aborted);
    assert_eq!(stopped.hits.len(), 1);
    assert_eq!(stopped.hits[0].endpoint, "162.159.192.8:2408");

    // Повторный stop_scan идемпотентен.
    let stopped2 = st.scanner().stop_scan().await;
    assert!(!stopped2.running);
    assert!(stopped2.aborted);
    assert_eq!(stopped2.hits.len(), 1);

    st.scanner().shutdown().await;
}

// B40: выбор маршрута по `link.kernel` и приоритет как в 2.x:
// выбор в запросе -> настройка -> WAN (туннель с `defaultRoute: true` без явного выбора не берётся).
#[test]
fn scanner_item11_route_resolution_kernel_iface_and_default_route_warp() {
    let acct = sample_account("r1", [72u8; 32]);
    let outer_acct = sample_account("r-outer", [73u8; 32]);
    let t_def = sample_tunnel(
        "t-def",
        "WARP Main",
        "opkgtun3",
        &outer_acct.public_key,
        true,
        true,
        false,
    );

    // 1. Явное совпадение только по link.kernel ("opkgtun3"), не по NDMS ("OpkgTun3").
    let r_ndms = resolve_scan_route("OpkgTun3", "", std::slice::from_ref(&t_def), "ppp0").unwrap();
    assert!(r_ndms.outer_tunnel.is_none());
    let r_kern = resolve_scan_route("opkgtun3", "", std::slice::from_ref(&t_def), "ppp0").unwrap();
    assert_eq!(r_kern.ifname, "opkgtun3");
    assert_eq!(r_kern.outer_tunnel.as_ref().unwrap().id, "t-def");

    // 2. Пустой ifname и пустой scan_interface -> идёт через WAN ("ppp0"), НЕ через defaultRoute WARP-туннель.
    let r_default = resolve_scan_route("", "", std::slice::from_ref(&t_def), "ppp0").unwrap();
    assert_eq!(r_default.ifname, "ppp0");
    assert!(
        r_default.outer_tunnel.is_none(),
        "без явного выбора скан обязан идти через WAN, а не через сломанный defaultRoute WARP"
    );

    // 3. Явный выбор в настройке (`config_iface = "opkgtun3"`) выбирает внешний WARP-туннель;
    //    явный выбор в запросе (`override_iface = "ppp0"`) перекрывает настройку.
    let r_cfg = resolve_scan_route("", "opkgtun3", std::slice::from_ref(&t_def), "ppp0").unwrap();
    assert_eq!(r_cfg.ifname, "opkgtun3");
    assert_eq!(r_cfg.outer_tunnel.as_ref().unwrap().id, "t-def");

    let r_ovr = resolve_scan_route("ppp0", "opkgtun3", std::slice::from_ref(&t_def), "ppp0").unwrap();
    assert_eq!(r_ovr.ifname, "ppp0");
    assert!(r_ovr.outer_tunnel.is_none());

    // Параметры для маршрута через внешний WARP: concurrency=1, pps=20, max_candidates<=120,
    // внешний IP исключён, адаптивность отключена, ifname = opkgtun3.
    let params = build_scan_params_for_route(
        &ScanRequest {
            max_candidates: 500,
            filters: Filters {
                adaptive: true,
                search_seconds: 30,
                ..Filters::default()
            },
            ..ScanRequest::default()
        },
        &acct,
        &AwgParams::default(),
        &ScanBuildContext {
            ifname: &r_cfg.ifname,
            outer_warp: r_cfg.outer_tunnel.as_ref(),
            exclude_endpoints: &[],
            used_ipv4: &["172.16.0.2".to_owned()],
            salt: 7,
            emit_rejects: false,
        },
    )
    .unwrap();
    assert_eq!(params.ifname, "opkgtun3");
    assert_eq!(params.concurrency, 1);
    assert_eq!(params.pps, 20);
    assert_eq!(params.max_candidates, 120);
    assert!(params.exclude_endpoints.contains(&"162.159.192.10".to_owned()));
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

    // 4. Выключенный defaultRoute туннель -> возвращается default WAN ("ppp0").
    let mut t_stopped = t_def.clone();
    t_stopped.running = false;
    let r_stopped = resolve_scan_route("", "", &[t_stopped], "ppp0").unwrap();
    assert_eq!(r_stopped.ifname, "ppp0");
    assert!(r_stopped.outer_tunnel.is_none());
}

// B18, B42: приоритет отдельного `scan_account`, отказ прерывать чужой/защищённый или внешний WARP,
// и узкий фолбэк только при неудаче регистрации на одном незащищённом собственном туннеле.
#[tokio::test]
async fn scanner_item12_dedicated_account_first_and_narrow_fallback() {
    let primary = sample_account("prim", [74u8; 32]);
    let scan_slot = sample_account("scan", [75u8; 32]);

    // 1. Свободный основной ключ -> Ready(primary).
    let data_free = ModuleData {
        account: Some(primary.clone()),
        ..ModuleData::default()
    };
    let plan = plan_scan_account_for_route(&data_free, &[], None).unwrap();
    assert!(matches!(plan, ScanAccountPlan::Ready(a) if a.id == "prim"));

    // 2. Основной ключ занят 1 своим (незащищённым) туннелем -> NeedDedicated с узким fallback.
    let own_tun = sample_tunnel("t-own", "WARP 1", "opkgtun1", &primary.public_key, true, false, false);
    let plan_own =
        plan_scan_account_for_route(&data_free, std::slice::from_ref(&own_tun), None).unwrap();
    assert!(matches!(
        plan_own,
        ScanAccountPlan::NeedDedicated {
            fallback_interrupt: Some(_),
            ..
        }
    ));

    // 3. Основной ключ занят чужим/защищённым туннелем (B18 по publicKey) -> NeedDedicated БЕЗ fallback.
    let prot_tun = sample_tunnel("t-prot", "Foreign", "opkgtun2", &primary.public_key, true, false, true);
    let plan_prot =
        plan_scan_account_for_route(&data_free, std::slice::from_ref(&prot_tun), None).unwrap();
    assert!(matches!(
        plan_prot,
        ScanAccountPlan::NeedDedicated {
            fallback_interrupt: None,
            ..
        }
    ));

    // 3б. Чужой туннель с `owned=false` (даже без флага protected) не допускает прерывания fallback.
    let mut foreign_non_prot = sample_tunnel("t-for", "Manual", "opkgtun5", &primary.public_key, true, false, false);
    foreign_non_prot.owned = false;
    let plan_foreign =
        plan_scan_account_for_route(&data_free, std::slice::from_ref(&foreign_non_prot), None)
            .unwrap();
    assert!(matches!(
        plan_foreign,
        ScanAccountPlan::NeedDedicated {
            fallback_interrupt: None,
            ..
        }
    ));

    // 4. Маршрут через внешний WARP тем же ключом -> NeedDedicated БЕЗ fallback.
    let plan_outer =
        plan_scan_account_for_route(&data_free, std::slice::from_ref(&own_tun), Some(&own_tun))
            .unwrap();
    assert!(matches!(
        plan_outer,
        ScanAccountPlan::NeedDedicated {
            fallback_interrupt: None,
            ..
        }
    ));

    // 5. Уже есть свободный scan_account -> Ready(scan_account) без новой регистрации.
    let data_with_slot = ModuleData {
        account: Some(primary.clone()),
        scan_account: Some(scan_slot.clone()),
        ..ModuleData::default()
    };
    let plan_slot = plan_scan_account_for_route(
        &data_with_slot,
        std::slice::from_ref(&own_tun),
        Some(&own_tun),
    )
    .unwrap();
    assert!(matches!(plan_slot, ScanAccountPlan::Ready(a) if a.id == "scan"));

    // 6. Оба слота заняты -> 409 key_in_use.
    let both_tunnels = vec![
        own_tun,
        sample_tunnel("t-scan", "WARP 2", "opkgtun4", &scan_slot.public_key, true, false, false),
    ];
    let err_both = plan_scan_account_for_route(&data_with_slot, &both_tunnels, None).unwrap_err();
    assert_eq!(err_both.code(), "freevpn.key_in_use");

    // 7. Рантайм без awgm-fetch при внешнем WARP тем же ключом отказывает 409 key_in_use.
    let primary_pub = primary.public_key.clone();
    let (_d, fake, st) = make_runtime_state(
        "fv-sc-item12",
        ModuleData {
            account: Some(primary.clone()),
            tunnel_accounts: vec![awgm_mod_freevpn::warp::TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-defaaa".into(),
                account: primary,
            }],
            owned: vec!["t-defaaa".into()],
            ..ModuleData::default()
        },
        Some("#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n"),
        Duration::from_millis(100),
    )
    .await;
    let mut def_tun: Value = core_tunnel();
    def_tun["id"] = json!("t-defaaa");
    def_tun["link"] = json!({"ndms": "OpkgTun3", "kernel": "opkgtun3"});
    def_tun["defaultRoute"] = json!(true);
    def_tun["createdBy"] = json!("freevpn");
    def_tun["publicKey"] = json!(primary_pub);
    def_tun["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
    fake.rule("GET", "/tunnels", 200, json!([def_tun]));

    let err = st
        .scanner()
        .start_scan(
            st.clone(),
            ScanRequest {
                ifname: "opkgtun3".into(),
                ..ScanRequest::default()
            },
            99,
            2000,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "freevpn.key_in_use");
}

// B68: чей ключ берёт поиск автоподмены; регистрации нет ни в одной ветви. Мутация: ключ туннеля раньше
// `scan_account` / не смотреть, чей ключ у внешнего туннеля / без аккаунта — сразу отказ → красный.
#[test]
fn auto_scan_account_prefers_free_keys() {
    let primary = sample_account("prim", [74u8; 32]);
    let scan_slot = sample_account("scan", [75u8; 32]);
    let own_acct = sample_account("own", [76u8; 32]);
    let data = |account: Option<&WarpAccount>, scan: Option<&WarpAccount>| ModuleData {
        account: account.cloned(),
        scan_account: scan.cloned(),
        tunnel_accounts: vec![warp::TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-own".to_owned(),
            account: own_acct.clone(),
        }],
        ..ModuleData::default()
    };
    let tun = |id: &str, key: &str| sample_tunnel(id, id, "opkgtun1", key, true, false, false);
    let own = tun("t-own", &own_acct.public_key);
    let on_primary = tun("t-prim", &primary.public_key);
    let on_scan = tun("t-scan", &scan_slot.public_key);
    let same_key = tun("t-same", &own_acct.public_key);
    let pick = |d: &ModuleData, tunnels: &[&TunnelRef], outer: Option<&TunnelRef>| {
        let tunnels: Vec<TunnelRef> = tunnels.iter().map(|t| (*t).clone()).collect();
        plan_auto_scan_account(d, &tunnels, outer, "t-own").map(|(a, _)| a.id.clone()).map_err(|e| e.code())
    };
    let both = data(Some(&primary), Some(&scan_slot));
    assert_eq!(pick(&both, &[&own], None), Ok("prim".to_owned()));
    assert_eq!(pick(&both, &[&own, &on_primary], None), Ok("scan".to_owned()));
    assert_eq!(pick(&both, &[&own, &on_primary, &on_scan], None), Ok("own".to_owned()));
    let one = data(Some(&primary), None);
    assert_eq!(pick(&one, &[&own, &on_primary], None), Ok("own".to_owned()));
    let busy = Err("freevpn.key_in_use");
    assert_eq!(pick(&one, &[&own, &on_primary, &same_key], None), busy);
    assert_eq!(pick(&one, &[&own, &on_primary], Some(&own)), busy, "поиск через сам туннель");
    // Основной аккаунт удалён, а у туннеля есть свой.
    assert_eq!(pick(&data(None, None), &[&own], None), Ok("own".to_owned()));
    let bare = ModuleData::default();
    assert_eq!(pick(&bare, &[&own], None), Err("freevpn.no_account"));
}

// B28–B30: подбор маскировки в ручном скане: единичный ответ первого прогона его не кончает,
// находки и `ScanStatus.awg` — от победившей маскировки, флаги AWG 3.0/3.1 сохраняются.
#[tokio::test]
async fn scanner_b28_b30_adaptive_mask_and_b26_enforcement() {
    let base_awg = AwgParams {
        signature_profile: "none".to_owned(),
        jc: 4,
        jmin: 40,
        jmax: 70,
        timing_jitter: true,
        content_padding: "10-50".to_owned(),
        random_trailers: true,
        disable_cookies: false,
        ..AwgParams::default()
    };
    let filters = Filters {
        protocol: Protocol::Awg,
        adaptive: true,
        search_seconds: 15,
        ..Filters::default()
    };

    // 1. При protocol=wg адаптивный бюджет равен 0.
    assert_eq!(
        adaptive_budget_ms(
            &Filters {
                protocol: Protocol::Wg,
                adaptive: true,
                search_seconds: 30,
                ..Filters::default()
            },
            false
        ),
        0
    );

    // 2. Рабочий путь `start_scan`: без сигнатуры отвечает один сервер из ста, с сигнатурой — все.
    let acct = sample_account("ad1", [76u8; 32]);
    let mut data = ModuleData {
        account: Some(acct),
        ..ModuleData::default()
    };
    data.config.awg = base_awg;
    let (_d, fake, st) = make_runtime_state(
        "fv-sc-adapt",
        data,
        Some(
            "#!/bin/sh\nbody=$(cat)\nprintf '{\"type\":\"start\",\"total\":1}\\n'\ncase \"$body\" in\n  *'\"i\":[\"\",'*) printf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.9:2408\",\"handshake_ms\":14,\"ping_ms\":1,\"colo\":\"ARN\",\"loc\":\"SE\",\"warp\":\"on\",\"tg_ok\":true}\\n'; printf '{\"type\":\"done\",\"scanned\":100,\"hits\":1,\"elapsed_ms\":10}\\n' ;;\n  *'\"emit_rejects\":true'*) printf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.7:2408\",\"handshake_ms\":14,\"ping_ms\":21,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'; printf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":15}\\n' ;;\nesac\n",
        ),
        Duration::from_millis(150),
    )
    .await;
    fake.rule("GET", "/tunnels", 200, json!([]));
    st.set_viewers(true);

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    fake.on("POST", "/events", move |r| {
        let _ = ev_tx.send(r.body.clone());
    });

    st.scanner()
        .start_scan(
            st.clone(),
            ScanRequest {
                filters,
                endpoints: vec!["162.159.192.7:2408".into()],
                ..ScanRequest::default()
            },
            123,
            3000,
        )
        .await
        .unwrap();

    let mut saw_masking_stage = false;
    loop {
        let ev = ev_rx.recv().await.unwrap();
        if ev.get("stream").is_some() && ev["data"]["stage"] == "masking" {
            saw_masking_stage = true;
        }
        if ev.get("resource").is_some() && ev["reason"] == "scan_finished" {
            break;
        }
    }
    assert!(saw_masking_stage, "ожидался переход в стадию masking");
    let st_final = st.scanner().scan_status();
    assert!(!st_final.running);
    assert_eq!(st_final.stage, ScanStage::Done);
    assert_eq!(st_final.hits.len(), 1);
    assert_eq!(st_final.hits[0].endpoint, "162.159.192.7:2408");
    assert_eq!(st_final.done, 1);
    let win_awg = st_final.awg.as_ref().expect("победившая маска в ScanStatus.awg");
    assert_eq!(win_awg.signature_profile, "quic_initial");
    assert!(win_awg.i1.starts_with("<b 0xc"), "{}", win_awg.i1);
    assert!(win_awg.timing_jitter);
    assert_eq!(win_awg.content_padding, "10-50");
    assert!(win_awg.random_trailers);
}

// B28: кандидаты подбора — профили-генераторы с 10 мусорными пакетами; повтором считается только
// то же сочетание профиля и мусора, поэтому настройка с jc 4 до них доходит.
#[test]
fn adaptive_candidates_have_enough_packets_and_skip_only_the_tried_one() {
    let base = |profile: &str, jc: u16| AwgParams {
        signature_profile: profile.to_owned(),
        jc,
        ..AwgParams::default()
    };
    let all = ["quic_initial", "dns", "dtls"];
    for (tried, want) in [
        (base("none", 4), &all[..]),
        (base("none", 10), &all[..]),
        (base("quic_initial", 4), &all[..]),
        (base("quic_initial", 10), &all[1..]),
        (AwgParams { jmin: 41, ..base("quic_initial", 10) }, &all[..]),
        (base("dtls", 10), &all[..2]),
    ] {
        assert_eq!(adaptive_profiles_for(&tried), want, "{} jc {}", tried.signature_profile, tried.jc);
    }
    for profile in all {
        let c = adaptive_candidate(profile, &base("none", 4)).unwrap();
        assert_eq!((c.jc, c.jmin, c.jmax), (10, 40, 70), "{profile}");
        assert!(!c.i1.is_empty(), "{profile}");
    }
}

fn find_junk_of(salt: u64) -> (u16, u16, u16) {
    let (c, _) = generate_find_junk_candidate("none", &AwgParams::default(), salt).unwrap();
    (c.jc, c.jmin, c.jmax)
}

// B31: `find-junk` перебирает 8..=12 пакетов: с меньшим числом рукопожатие не проходит, и попытка
// была бы потрачена зря.
#[test]
fn find_junk_candidates_have_enough_packets() {
    let seen: std::collections::BTreeSet<u16> = (0..500).map(|s| find_junk_of(s).0).collect();
    assert_eq!(seen.into_iter().collect::<Vec<_>>(), [8, 9, 10, 11, 12]);
}

// B31: испробованное сочетание второй раз не проверяется.
#[tokio::test]
async fn find_junk_does_not_repeat_a_tried_candidate() {
    // Соль, на которой генератор повторился бы среди 30 попыток.
    let salts = |salt: u64| (1..=30u64).map(move |n| salt.wrapping_add(n * 0x9e37_79b9));
    let salt = (0..5000)
        .find(|s| {
            let distinct: std::collections::BTreeSet<_> = salts(*s).map(find_junk_of).collect();
            distinct.len() < 30
        })
        .expect("соль с повтором");
    let (d, fake, st) = make_runtime_state(
        "fv-fj-repeat",
        ModuleData {
            account: Some(sample_account("fj2", [78u8; 32])),
            ..ModuleData::default()
        },
        Some("#!/bin/sh\ncat >> \"$(dirname \"$0\")/stdin.log\"\necho >> \"$(dirname \"$0\")/stdin.log\"\nprintf '{\"type\":\"done\",\"scanned\":15}\\n'\n"),
        Duration::from_millis(150),
    )
    .await;
    fake.rule("GET", "/tunnels", 200, json!([]));
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    fake.on("POST", "/events", move |r| {
        let _ = ev_tx.send(r.body.clone());
    });
    st.scanner()
        .start_find_junk(
            st.clone(),
            FindJunkRequest {
                max_attempts: 30,
                per_subnet: 1,
                ..FindJunkRequest::default()
            },
            salt,
            4000,
        )
        .await
        .unwrap();
    while ev_rx.recv().await.unwrap()["reason"] != "find_junk_finished" {}
    let tried: Vec<Value> = std::fs::read_to_string(d.join("mod/bin/stdin.log"))
        .unwrap()
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["awg"].clone())
        .collect();
    assert_eq!(tried.len(), 30);
    for (i, t) in tried.iter().enumerate() {
        assert!(!tried[..i].contains(t), "попытка {} повторяет прежнюю: {t}", i + 1);
    }
}

// B31–B36, B38: find-junk выборка, B26-запрет именованных профилей, отсев incomplete,
// run_id_mismatch, no_working_attempt, сохранение AWG 3.0/3.1 и потолок потоков 16 КиБ.
#[tokio::test]
async fn find_junk_b31_b36_ranking_incomplete_run_id_and_apply() {
    // 1. Профили-генераторы и пресеты доменов здесь отклоняются 400: перебирается один мусор.
    for bad in ["quic_initial", "stun", "dns", "dtls", "sip"] {
        let err = normalize_find_junk_request(FindJunkRequest {
            i1_profile: bad.to_owned(),
            ..FindJunkRequest::default()
        })
        .unwrap_err();
        assert_eq!(err.code(), "freevpn.invalid_input", "{bad}");
    }
    let err_preset = normalize_find_junk_request(FindJunkRequest {
        host_preset: "ru".to_owned(),
        ..FindJunkRequest::default()
    })
    .unwrap_err();
    assert_eq!(err_preset.code(), "freevpn.invalid_input");

    // 2. Выборка покрывает все подсети WARP; для outer_warp ограничивается 1 на подсеть.
    let s2 = build_sample_endpoints(2, false, 77);
    let subnets: std::collections::BTreeSet<&str> = s2
        .iter()
        .map(|ep| ep.rsplit_once('.').unwrap().0)
        .collect();
    assert_eq!(subnets.len(), DEFAULT_PREFIXES.len());
    let s_outer = build_sample_endpoints(4, true, 77);
    assert_eq!(s_outer.len(), DEFAULT_PREFIXES.len());

    // 3. Координатор: incomplete не ранжируется, thresholdPct останавливает рано,
    //    apply проверяет run_id и сохраняет AWG 3.0/3.1 флаги.
    let mut coord = FindJunkCoordinator::new();
    let norm = normalize_find_junk_request(FindJunkRequest {
        i1_profile: "none".to_owned(),
        max_attempts: 4,
        threshold_pct: 80,
        per_subnet: 1,
        ..FindJunkRequest::default()
    })
    .unwrap();
    let run_id = coord.begin_preparing(&norm, 100);
    assert!(coord.activate_prepared(run_id, String::new()));

    let stop1 = coord.record_attempt(
        run_id,
        JunkAttempt {
            attempt: 1,
            awg: AwgParams {
                jc: 5,
                jmin: 20,
                jmax: 60,
                ..AwgParams::default()
            },
            profile: "none".to_owned(),
            working: 5,
            scanned: 5,
            total: 10,
            pct: 0,
            avg_ping_ms: 10,
            duration_ms: 100,
            incomplete: false,
            good_enough: false,
        },
    );
    assert!(!stop1);
    assert!(
        coord.status().best.is_none(),
        "неполная попытка (scanned < total) не должна становиться best"
    );

    let stop2 = coord.record_attempt(
        run_id,
        JunkAttempt {
            attempt: 2,
            awg: AwgParams {
                jc: 6,
                jmin: 30,
                jmax: 80,
                ..AwgParams::default()
            },
            profile: "none".to_owned(),
            working: 9,
            scanned: 10,
            total: 10,
            pct: 0,
            avg_ping_ms: 25,
            duration_ms: 120,
            incomplete: false,
            good_enough: false,
        },
    );
    assert!(stop2, "90% >= 80% должно дать досрочную остановку");
    assert_eq!(coord.status().best.as_ref().unwrap().attempt, 2);
    coord.finish(run_id, None, None, false, 105);

    let mut data = ModuleData::default();
    data.config.awg.timing_jitter = true;
    data.config.awg.content_padding = "10-40".to_owned();
    data.config.awg.disable_cookies = true;

    // Неверный run_id -> 409 run_id_mismatch.
    let mismatch = coord
        .apply(
            &FindJunkApplyRequest {
                run_id: run_id + 1,
                ..FindJunkApplyRequest::default()
            },
            &mut data,
        )
        .unwrap_err();
    assert_eq!(mismatch.code(), "freevpn.run_id_mismatch");

    // Неполная попытка 1 -> 409 no_working_attempt.
    let incomplete_err = coord
        .apply(
            &FindJunkApplyRequest {
                run_id,
                attempt: 1,
                ..FindJunkApplyRequest::default()
            },
            &mut data,
        )
        .unwrap_err();
    assert_eq!(incomplete_err.code(), "freevpn.no_working_attempt");

    // Применение лучшей попытки сохраняет AWG 3.0/3.1 флаги из data.config.awg.
    let (applied, applied_attempt) = coord
        .apply(
            &FindJunkApplyRequest {
                run_id,
                ..FindJunkApplyRequest::default()
            },
            &mut data,
        )
        .unwrap();
    assert_eq!(applied_attempt, 2);
    assert_eq!(applied.jc, 6);
    assert_eq!(applied.jmin, 30);
    assert_eq!(applied.jmax, 80);
    assert!(applied.timing_jitter);
    assert_eq!(applied.content_padding, "10-40");
    assert!(applied.disable_cookies);

    // 4. Потолок событий потоков ≤ 16 КиБ (MODULES.md §2):
    //    - 20 находок с общей маской `awg` помещаются целиком без `truncated`;
    //    - 300 находок усекаются двоичным поиском с флагом `truncated: true`.
    let custom_awg = AwgParams {
        signature_profile: "custom".to_owned(),
        i1: "<b 0xdeadbeef0102030405060708090a0b0c>".to_owned(),
        ..AwgParams::default()
    };
    let make_hits = |n: usize| -> Vec<Hit> {
        (0..n)
            .map(|i| Hit {
                endpoint: format!("162.159.192.{}:2408", i % 250 + 1),
                handshake_ms: 10,
                ping_ms: 20,
                colo: "HEL".to_owned(),
                warp: "on".to_owned(),
                tg_ok: true,
            })
            .collect()
    };
    let normal_scan = ScanStatus {
        run_id: 1,
        awg: Some(custom_awg.clone()),
        hits: make_hits(20),
        ..ScanStatus::default()
    };
    let normal_ev = bounded_scan_stream_event(&normal_scan).expect("20 находок должны уместиться");
    let normal_val: Value = serde_json::to_value(&normal_ev).unwrap();
    assert_eq!(normal_val["data"]["hits"].as_array().unwrap().len(), 20);
    assert!(normal_val["data"].get("truncated").is_none());

    let huge_scan = ScanStatus {
        run_id: 1,
        awg: Some(custom_awg),
        hits: make_hits(300),
        ..ScanStatus::default()
    };
    let scan_ev = bounded_scan_stream_event(&huge_scan).expect("поток scan должен уложиться");
    assert!(serde_json::to_vec(&scan_ev).unwrap().len() <= MAX_EVENT_BODY_BYTES);
    let scan_val: Value = serde_json::to_value(&scan_ev).unwrap();
    assert_eq!(scan_val["data"]["truncated"], true);
    let kept_hits = scan_val["data"]["hits"].as_array().unwrap().len();
    assert!(
        (100..300).contains(&kept_hits),
        "двоичный поиск должен сохранять максимум помещающихся находок, а не сбрасывать половину: {kept_hits}"
    );

    let huge_fj = FindJunkStatus {
        run_id: 1,
        attempts: (1..=100)
            .map(|i| JunkAttempt {
                attempt: i,
                awg: AwgParams {
                    signature_profile: "custom".to_owned(),
                    i1: "<b 0xdeadbeef0102030405060708090a0b0c>".to_owned(),
                    ..AwgParams::default()
                },
                profile: "custom".to_owned(),
                working: 10,
                scanned: 10,
                total: 10,
                pct: 100,
                avg_ping_ms: 20,
                duration_ms: 50,
                incomplete: false,
                good_enough: true,
            })
            .collect(),
        ..FindJunkStatus::default()
    };
    let fj_ev = bounded_find_junk_stream_event(&huge_fj).expect("поток find_junk должен уложиться");
    assert!(serde_json::to_vec(&fj_ev).unwrap().len() <= MAX_EVENT_BODY_BYTES);
    let fj_val: Value = serde_json::to_value(&fj_ev).unwrap();
    assert_eq!(fj_val["data"]["truncated"], true);

    // 5. Рантайм find-junk + autoApply публикует find_junk_started, find_junk_applied, find_junk_finished.
    let acct = sample_account("fj1", [77u8; 32]);
    let (_d, fake, st) = make_runtime_state(
        "fv-fj-run",
        ModuleData {
            account: Some(acct),
            ..ModuleData::default()
        },
        Some(
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":15}\\n'\nfor i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do\n  printf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.%s:2408\",\"handshake_ms\":10,\"ping_ms\":20,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n' \"$i\"\ndone\nprintf '{\"type\":\"done\",\"scanned\":15,\"hits\":15,\"elapsed_ms\":30}\\n'\n",
        ),
        Duration::from_millis(150),
    )
    .await;
    fake.rule("GET", "/tunnels", 200, json!([]));

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    fake.on("POST", "/events", move |r| {
        let _ = ev_tx.send(r.body.clone());
    });

    let fj_started = st
        .scanner()
        .start_find_junk(
            st.clone(),
            FindJunkRequest {
                i1_profile: "none".to_owned(),
                max_attempts: 2,
                threshold_pct: 80,
                per_subnet: 1,
                auto_apply: true,
                ..FindJunkRequest::default()
            },
            55,
            4000,
        )
        .await
        .unwrap();
    assert!(fj_started.running);

    let mut reasons = Vec::new();
    loop {
        let ev = ev_rx.recv().await.unwrap();
        if ev.get("resource").is_some()
            && let Some(r) = ev["reason"].as_str()
        {
            reasons.push(r.to_owned());
            if r == "find_junk_finished" {
                break;
            }
        }
    }
    assert!(reasons.contains(&"find_junk_started".to_owned()), "{reasons:?}");
    assert!(reasons.contains(&"find_junk_applied".to_owned()), "{reasons:?}");
    assert!(reasons.contains(&"find_junk_finished".to_owned()), "{reasons:?}");

    let fj_final = st.scanner().find_junk_status();
    assert!(!fj_final.running);
    assert!(fj_final.applied);
    assert_eq!(fj_final.applied_attempt, 1);
    assert_eq!(fj_final.attempts.len(), 1);
    assert_eq!(st.data().config.awg.jc, fj_final.best.as_ref().unwrap().awg.jc);
}

fn decode_hex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "hex должен иметь чётную длину: {s}");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

// Границы CPS, энтропии, времени и входа движка (B20–B22, B26):
// - реальная энтропия (/dev/urandom) и текущее время (<t>) при развороте CPS I1..I5;
// - нормализация jmin <= 1280, max_rtt_ms <= 600_000, потолок 1400 Б для сканера,
//   подгонка nested <= 1200 Б и отказ на IPv6 в ScanRequest.endpoints.
#[test]
fn scanner_runtime_cps_entropy_time_and_engine_bounds() {
    let acct = sample_account("cps1", [81u8; 32]);
    let custom_awg = AwgParams {
        signature_profile: "custom".to_owned(),
        jc: 4,
        jmin: 20,
        jmax: 60,
        i1: "<b 0xabcd><t><r 16><rc 8><rd 8>".to_owned(),
        ..AwgParams::default()
    };
    let ctx = ScanBuildContext {
        ifname: "ppp0",
        outer_warp: None,
        exclude_endpoints: &[],
        used_ipv4: &[],
        salt: 1,
        emit_rejects: false,
    };
    let before = current_unix_u32();
    let p1 = build_scan_params_for_route(&ScanRequest::default(), &acct, &custom_awg, &ctx).unwrap();
    let p2 = build_scan_params_for_route(&ScanRequest::default(), &acct, &custom_awg, &ctx).unwrap();
    let after = current_unix_u32();

    let raw1 = decode_hex(&p1.awg.i[0]);
    let raw2 = decode_hex(&p2.awg.i[0]);
    assert_eq!(raw1.len(), 2 + 4 + 16 + 8 + 8);
    assert_eq!(raw2.len(), raw1.len());
    assert_eq!(&raw1[0..2], &[0xab, 0xcd]);

    let ts = u32::from_be_bytes([raw1[2], raw1[3], raw1[4], raw1[5]]);
    assert!(
        ts != 0 && (before..=after.saturating_add(2)).contains(&ts),
        "ts={ts}, before={before}, after={after}"
    );

    let rand1 = &raw1[6..22];
    let rand2 = &raw2[6..22];
    assert!(!rand1.iter().all(|&b| b == 0x5a), "случайный блок не должен заполняться константой 0x5a");
    assert_ne!(rand1, rand2, "два последовательных разворота <r 16> должны отличаться");
    assert!(raw1[22..30].iter().all(|b| b.is_ascii_alphabetic()));
    assert!(raw1[30..38].iter().all(|b| b.is_ascii_digit()));

    // jmin > 1280 ограничивается до 1280, jmin <= jmax <= 1280.
    let norm_awg = normalize_awg_params(AwgParams {
        jc: 200,
        jmin: 2000,
        jmax: 70,
        ..AwgParams::default()
    });
    assert_eq!(norm_awg.jc, 128);
    assert_eq!(norm_awg.jmin, 1280);
    assert_eq!(norm_awg.jmax, 1280);

    // 1450-байтовый I1 отклоняется на прямом маршруте (>1400 Б в c-core/warpscout),
    // но подгоняется до 1200 Б на маршруте через внешний WARP.
    let big_awg = AwgParams {
        signature_profile: "custom".to_owned(),
        i1: "<r 1450>".to_owned(),
        ..AwgParams::default()
    };
    let err_big = build_scan_params_for_route(&ScanRequest::default(), &acct, &big_awg, &ctx).unwrap_err();
    assert_eq!(err_big.code(), "freevpn.invalid_input");

    let outer = sample_tunnel("t-outaaa", "WARP Outer", "opkgtun3", "outer-pub", true, false, false);
    let nested_ctx = ScanBuildContext {
        ifname: "opkgtun3",
        outer_warp: Some(&outer),
        exclude_endpoints: &[],
        used_ipv4: &[],
        salt: 2,
        emit_rejects: false,
    };
    let nested_p = build_scan_params_for_route(&ScanRequest::default(), &acct, &big_awg, &nested_ctx).unwrap();
    assert_eq!(decode_hex(&nested_p.awg.i[0]).len(), 1200);

    // IPv6 endpoint в ScanRequest отклоняется 400 (движок поддерживает только IPv4).
    let err_v6 = build_scan_params_for_route(
        &ScanRequest {
            endpoints: vec!["[2606:4700:d0::a29f:c001]:2408".to_owned()],
            ..ScanRequest::default()
        },
        &acct,
        &AwgParams::default(),
        &ctx,
    )
    .unwrap_err();
    assert_eq!(err_v6.code(), "freevpn.invalid_input");

    // max_rtt_ms ограничивается до 600_000 (main.c:390).
    let norm_f = normalize_filters(Filters {
        max_rtt_ms: 999_999,
        ..Filters::default()
    });
    assert_eq!(norm_f.max_rtt_ms, 600_000);
}

// JSONL-события `type="error"` редактируют секреты до `on_event`
// и до записи в `ScanStatus.error`.
#[tokio::test]
async fn scanner_engine_error_event_redacts_secrets() {
    let dir = TmpDir::new("fv-sc-redact-ev");
    let acct = sample_account("red1", [82u8; 32]);
    let mut params = build_scan_params_for_route(
        &ScanRequest {
            endpoints: vec!["162.159.192.1:2408".into()],
            ..ScanRequest::default()
        },
        &acct,
        &AwgParams::default(),
        &ScanBuildContext {
            ifname: "ppp0",
            outer_warp: None,
            exclude_endpoints: &[],
            used_ipv4: &[],
            salt: 5,
            emit_rejects: false,
        },
    )
    .unwrap();
    params.preshared_key = "TOP-SECRET-PSK-VAL".to_owned();

    let bin = dir.join("err-ev.sh");
    write_exec(
        &bin,
        &format!(
            "#!/bin/sh\ncat >/dev/null\nprintf '{{\"type\":\"error\",\"message\":\"leak %s and %s\"}}\\n' '{}' 'TOP-SECRET-PSK-VAL'\nexit 1\n",
            acct.private_key,
        ),
    );
    let (_tx, mut rx) = watch::channel(false);
    let mut coord = ScanCoordinator::new();
    let run_id = coord.begin_preparing(100);
    assert!(coord.activate_prepared(run_id, acct.public_key.clone()));
    let mut seen_messages = Vec::new();
    let err = run_warpscout_process(
        &bin,
        &params,
        &mut rx,
        Instant::now() + Duration::from_secs(5),
        Duration::from_millis(200),
        |ev| {
            if ev.kind == "error" {
                seen_messages.push(ev.message.clone());
            }
            let _ = coord.on_event(run_id, &ev, &params);
        },
    )
    .await
    .unwrap_err();

    assert_eq!(seen_messages.len(), 1);
    for text in [&seen_messages[0], &coord.status().error, &err.to_string()] {
        assert!(!text.contains(&acct.private_key), "private_key утёк: {text}");
        assert!(!text.contains("TOP-SECRET-PSK-VAL"), "preshared_key утёк: {text}");
        assert!(text.contains("<redacted>"), "ожидалась замена <redacted>: {text}");
    }
}

// Изоляция остановки по runId и отмена регистрации до спавна `awgm-warpscout`:
// - `stop_for_run` не затрагивает новый прогон и его защищённый ключ;
// - `stop_scan` не трогает активный `find-junk` и его ключ;
// - `stop_scan` во время регистрации `scan_account` отменяет запуск до спавна `awgm-warpscout`;
// - конкурентный запуск при занятом сканере отклоняется `scanner_busy` без сети.
#[tokio::test]
async fn scanner_stop_run_id_isolation_registration_abort_and_busy_no_net() {
    // 1. Координаторы: `stop_for_run(old_id)` не трогает новый активный прогон.
    let mut sc = ScanCoordinator::new();
    let r1 = sc.begin_preparing(100);
    assert!(sc.activate_prepared(r1, "key-1".to_owned()));
    sc.finish(r1, None, None, false, 101);
    let r2 = sc.begin_preparing(102);
    assert!(sc.activate_prepared(r2, "key-2".to_owned()));
    assert!(!sc.stop_for_run(r1, 103));
    assert!(sc.is_running());
    assert_eq!(sc.status().run_id, r2);

    let mut fj = FindJunkCoordinator::new();
    let norm_fj = normalize_find_junk_request(FindJunkRequest::default()).unwrap();
    let fj1 = fj.begin_preparing(&norm_fj, 100);
    assert!(fj.activate_prepared(fj1, "ppp0".to_owned()));
    fj.finish(fj1, None, None, false, 101);
    let fj2 = fj.begin_preparing(&norm_fj, 102);
    assert!(fj.activate_prepared(fj2, "ppp0".to_owned()));
    assert!(!fj.stop_for_run(fj1, 103));
    assert!(fj.is_running());
    assert_eq!(fj.status().run_id, fj2);

    // 2. Рантайм: `stop_scan` во время регистрации `scan_account` отменяет запуск без спавна сканера.
    let primary = sample_account("race-prim", [83u8; 32]);
    let primary_pub = primary.public_key.clone();
    let d = TmpDir::new("fv-sc-reg-abort");
    std::fs::create_dir(d.join("data")).unwrap();
    let init_data = ModuleData {
        account: Some(primary.clone()),
        tunnel_accounts: vec![awgm_mod_freevpn::warp::TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-ownaaa".into(),
            account: primary,
        }],
        owned: vec!["t-ownaaa".into()],
        ..ModuleData::default()
    };
    std::fs::write(
        d.join("data/freevpn.json"),
        serde_json::to_vec_pretty(&init_data).unwrap(),
    )
    .unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let mut own_tun: Value = core_tunnel();
    own_tun["id"] = json!("t-ownaaa");
    own_tun["defaultRoute"] = json!(false);
    own_tun["createdBy"] = json!("freevpn");
    own_tun["publicKey"] = json!(primary_pub);
    own_tun["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
    fake.rule("GET", "/tunnels", 200, json!([own_tun]));

    let entered_fifo = d.join("entered.fifo");
    let release_fifo = d.join("release.fifo");
    for fifo in [&entered_fifo, &release_fifo] {
        let st = Command::new("mkfifo").arg(fifo).status().expect("mkfifo");
        assert!(st.success());
    }
    let entered_rw = OpenOptions::new().read(true).write(true).open(&entered_fifo).unwrap();
    let mut release_rw = OpenOptions::new().read(true).write(true).open(&release_fifo).unwrap();

    let fake_fetch = d.join("fake-fetch.sh");
    write_exec(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r _line\nprintf 'IN\\n' > '{}'\nread -r _go < '{}'\nprintf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-reg-1\",\"token\":\"tok-reg-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n",
            entered_fifo.display(),
            release_fifo.display(),
            WARP_PEER_PUBLIC_KEY,
        ),
    );
    let spawned_marker = d.join("warpscout-spawned");
    let mod_dir = d.join("mod");
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        &format!(
            "#!/bin/sh\ncat >/dev/null\ntouch '{}'\nprintf '{{\"type\":\"done\",\"scanned\":0,\"hits\":0}}\\n'\n",
            spawned_marker.display(),
        ),
    );

    let core = Core::new(d.join("c.sock"), NAME.parse().unwrap());
    let store = awgm_store::load::<ModuleData>(
        d.join("data/freevpn.json"),
        DATA_SCHEMA_VERSION,
        |_| {},
    )
    .unwrap();
    let st = St::with_runtime(
        store,
        core,
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(Some(fake_fetch), None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(mod_dir, Duration::from_millis(150)),
    );

    let st_start = st.clone();
    let start_task = tokio::spawn(async move {
        st_start
            .scanner()
            .start_scan(
                st_start.clone(),
                ScanRequest {
                    endpoints: vec!["162.159.192.1:2408".into()],
                    ..ScanRequest::default()
                },
                77,
                5000,
            )
            .await
    });

    // Ждём входа в фейковый awgm-fetch без sleep.
    let wait_entered = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let mut br = BufReader::new(entered_rw);
        let _ = br.read_line(&mut line);
        line
    });
    assert_eq!(wait_entered.await.unwrap().trim(), "IN");

    // Останавливаем скан пока идёт регистрация scan_account.
    let _ = st.scanner().stop_scan().await;

    // Отпускаем awgm-fetch: start_scan должен завершиться отменой БЕЗ запуска awgm-warpscout.
    release_rw.write_all(b"GO\n").unwrap();
    release_rw.flush().unwrap();

    let start_res = start_task.await.unwrap().unwrap();
    assert!(!start_res.running, "скан не должен запускаться после stop_scan во время регистрации");
    assert!(start_res.aborted);
    assert!(
        !spawned_marker.exists(),
        "awgm-warpscout не должен был запускаться после отмены во время регистрации"
    );
    assert!(!st.scanner().is_key_protected(&primary_pub));
    if let Some(scan_acct) = st.data().scan_account.as_ref() {
        assert!(!st.scanner().is_key_protected(&scan_acct.public_key));
    }

    // 3. Активный find-junk: stop_scan не снимает ключ, а конкурентные start_scan/start_find_junk
    //    отклоняются scanner_busy БЕЗ дополнительных обращений к GET /tunnels.
    let busy_bin = d.join("mod/bin/awgm-warpscout");
    write_exec(
        &busy_bin,
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":15}\\n'\nexec sleep 30\n",
    );
    let fj_started = st
        .scanner()
        .start_find_junk(
            st.clone(),
            FindJunkRequest {
                i1_profile: "none".to_owned(),
                max_attempts: 1,
                per_subnet: 1,
                ..FindJunkRequest::default()
            },
            88,
            5100,
        )
        .await
        .unwrap();
    assert!(fj_started.running);
    let scan_pub = st
        .data()
        .scan_account
        .as_ref()
        .map(|a| a.public_key.clone())
        .unwrap_or_else(|| primary_pub.clone());
    assert!(
        st.scanner().is_key_protected(&scan_pub),
        "ключ find-junk должен быть защищён"
    );

    // stop_scan не должен останавливать find-junk или снимать его ключ.
    let _ = st.scanner().stop_scan().await;
    assert!(st.scanner().find_junk_status().running);
    assert!(st.scanner().is_key_protected(&scan_pub));

    let count_net_reqs = || {
        fake.requests()
            .into_iter()
            .filter(|r| r.path == "/tunnels" || r.path.starts_with("/ndms/"))
            .count()
    };
    let reqs_before = count_net_reqs();
    let e_scan = st
        .scanner()
        .start_scan(st.clone(), ScanRequest::default(), 89, 5101)
        .await
        .unwrap_err();
    assert_eq!(e_scan.code(), "freevpn.scanner_busy");
    let e_fj = st
        .scanner()
        .start_find_junk(st.clone(), FindJunkRequest::default(), 90, 5102)
        .await
        .unwrap_err();
    assert_eq!(e_fj.code(), "freevpn.scanner_busy");
    assert_eq!(
        count_net_reqs(),
        reqs_before,
        "при scanner_busy не должно быть обращений к /tunnels или /ndms/*"
    );

    let fj_stopped = st.scanner().stop_find_junk().await;
    assert!(!fj_stopped.running);
    assert!(fj_stopped.aborted);
    assert!(!st.scanner().is_key_protected(&scan_pub));
    st.scanner().shutdown().await;
}

// B46, B47, B49: доменные инварианты «Получить WARP»:
// - по умолчанию exclude_colos == ["DME", "LED"] и adaptive=true;
// - явный пустой exclude_colos=[] снимает исключение;
// - валидация отклоняет IPv6, невалидный таймаут/интерфейс/маршрут API/relay (без утечки URL);
// - GetWarpCoordinator игнорирует чужой run_id, а поток freevpn.get_warp укладывается в 16 КиБ.
#[test]
fn get_warp_coordinator_filters_validation_and_stream_bounds() {
    let saved = FreeVpnConfig::default().exclude_colos;
    let def_filters = build_get_warp_filters(&GetWarpRequest::default(), &saved);
    assert_eq!(def_filters.protocol, Protocol::Awg);
    assert!(def_filters.adaptive);
    assert_eq!(
        def_filters.exclude_colos,
        DEFAULT_EXCLUDE_COLOS
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
    );

    let custom_filters = build_get_warp_filters(
        &GetWarpRequest {
            exclude_colos: Some(Vec::new()),
            ..GetWarpRequest::default()
        },
        &saved,
    );
    assert!(custom_filters.exclude_colos.is_empty());

    assert!(validate_get_warp_request(&GetWarpRequest::default()).is_ok());

    let err_v6 = validate_get_warp_request(&GetWarpRequest {
        endpoints: vec!["[2606:4700:d0::a29f:c001]:2408".into()],
        ..GetWarpRequest::default()
    })
    .unwrap_err();
    assert_eq!(err_v6.code(), "freevpn.invalid_input");

    let err_route = validate_get_warp_request(&GetWarpRequest {
        api_ifname: "ppp0".into(),
        ..GetWarpRequest::default()
    })
    .unwrap_err();
    assert_eq!(err_route.code(), "freevpn.invalid_input");

    let secret_relay = "http://127.0.0.1/secret-path-token";
    let err_relay = validate_get_warp_request(&GetWarpRequest {
        relay_url: secret_relay.into(),
        ..GetWarpRequest::default()
    })
    .unwrap_err();
    assert_eq!(err_relay.code(), "freevpn.invalid_input");
    assert!(!err_relay.to_string().contains("secret-path-token"));

    let mut coord = GetWarpCoordinator::new();
    let r1 = coord.start(true, false, "", 100).unwrap();
    assert_eq!(coord.status().stage, GetWarpStage::Account);
    assert_eq!(coord.status().step, 1);
    assert_eq!(coord.status().total_steps, 4);
    assert!(!coord.set_stage(r1 + 99, GetWarpStage::Create));
    assert_eq!(coord.status().stage, GetWarpStage::Account);
    assert!(coord.set_stage(r1, GetWarpStage::Search));
    assert_eq!(coord.status().step, 2);
    assert!(coord.finish_cancelled(r1, 105));
    assert!(!coord.is_running());
    assert_eq!(coord.status().stage, GetWarpStage::Cancelled);
    assert!(coord.status().aborted);

    let huge = GetWarpStatus {
        run_id: 1,
        running: false,
        stage: GetWarpStage::Failed,
        failed_stage: Some(GetWarpStage::Search),
        error_code: "freevpn.upstream_error".to_owned(),
        error: "x".repeat(32_000),
        ..GetWarpStatus::default()
    };
    let ev = bounded_get_warp_stream_event(&huge).expect("поток get_warp должен уложиться в 16 КиБ");
    let raw = serde_json::to_vec(&ev).unwrap();
    assert!(raw.len() <= MAX_EVENT_BODY_BYTES);
}

// B48: отмена «Получить WARP» на стадии регистрации безопасно сохраняет успешную регистрацию на диск
// без запуска awgm-warpscout; отмена на стадии скана гарантированно останавливает движок.
#[tokio::test]
async fn get_warp_cancel_during_registration_persists_account_and_cancel_during_scan_kills_engine() {
    let d = TmpDir::new("fv-gw-cancel");
    std::fs::create_dir(d.join("data")).unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    fake.rule("GET", "/tunnels", 200, json!([]));
    fake.rule("POST", "/tunnels", 201, json!({"id": "t-never2"}));

    let entered_fifo = d.join("gw-c-in.fifo");
    let release_fifo = d.join("gw-c-go.fifo");
    for fifo in [&entered_fifo, &release_fifo] {
        let st = Command::new("mkfifo").arg(fifo).status().expect("mkfifo");
        assert!(st.success());
    }
    let entered_rw = OpenOptions::new().read(true).write(true).open(&entered_fifo).unwrap();
    let mut release_rw = OpenOptions::new().read(true).write(true).open(&release_fifo).unwrap();

    let fake_fetch = d.join("fake-fetch.sh");
    write_exec(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r _line\nprintf 'IN\\n' > '{}'\nread -r _go < '{}'\nprintf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-persisted-1\",\"token\":\"tok-persisted-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n",
            entered_fifo.display(),
            release_fifo.display(),
            WARP_PEER_PUBLIC_KEY,
        ),
    );
    let spawned_marker = d.join("warpscout-spawned");
    let mod_dir = d.join("mod");
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        &format!(
            "#!/bin/sh\ncat >/dev/null\ntouch '{}'\nprintf '{{\"type\":\"start\",\"total\":5}}\\n'\nexec sleep 30\n",
            spawned_marker.display(),
        ),
    );

    let core = Core::new(d.join("c.sock"), NAME.parse().unwrap());
    let store = awgm_store::load::<ModuleData>(
        d.join("data/freevpn.json"),
        DATA_SCHEMA_VERSION,
        |_| {},
    )
    .unwrap();
    let st = St::with_runtime(
        store,
        core,
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(Some(fake_fetch), None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(mod_dir.clone(), Duration::from_millis(150)),
    );

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    fake.on("POST", "/events", move |r| {
        let _ = ev_tx.send(r.body.clone());
    });

    // 1. Запускаем «Получить WARP» без аккаунта, ждём входа в awgm-fetch, отменяем операцию.
    let started = st
        .scanner()
        .start_get_warp(st.clone(), GetWarpRequest::default(), 11, 6000)
        .await
        .unwrap();
    assert!(started.running);
    assert_eq!(started.stage, GetWarpStage::Account);

    let wait_in = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let mut br = BufReader::new(entered_rw);
        let _ = br.read_line(&mut line);
        line
    });
    assert_eq!(wait_in.await.unwrap().trim(), "IN");

    let cancelled = st.scanner().stop_get_warp().await;
    assert!(!cancelled.running);
    assert_eq!(cancelled.stage, GetWarpStage::Cancelled);
    assert!(cancelled.aborted);
    assert!(!spawned_marker.exists(), "движок не должен запускаться после отмены");

    // Отпускаем ответ Cloudflare: фоновая задача обязана дописать регистрацию на диск.
    release_rw.write_all(b"GO\n").unwrap();
    release_rw.flush().unwrap();
    loop {
        let ev = ev_rx.recv().await.expect("событие сохранения аккаунта");
        if ev["reason"] == "account_registered" {
            break;
        }
    }
    assert_eq!(
        st.data().account.as_ref().map(|a| a.id.as_str()),
        Some("gw-persisted-1"),
        "успешная регистрация Cloudflare должна сохраниться на диск несмотря на отмену"
    );
    assert!(st.data().pending_register.is_none());

    // 2. Повторный запуск уже с аккаунтом доходит до сканера; отмена убивает процесс и не создаёт туннель.
    let scout_in_fifo = d.join("gw-sc-in.fifo");
    let st_mk = Command::new("mkfifo").arg(&scout_in_fifo).status().expect("mkfifo");
    assert!(st_mk.success());
    let scout_in_rw = OpenOptions::new().read(true).write(true).open(&scout_in_fifo).unwrap();
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        &format!(
            "#!/bin/sh\ncat >/dev/null\ntrap '' TERM\nprintf 'SCOUT\\n' > '{}'\nprintf '{{\"type\":\"start\",\"total\":10}}\\n'\nexec sleep 30\n",
            scout_in_fifo.display(),
        ),
    );

    let started2 = st
        .scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.5:2408".into()],
                ..GetWarpRequest::default()
            },
            12,
            6100,
        )
        .await
        .unwrap();
    assert!(started2.running);

    let wait_scout = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let mut br = BufReader::new(scout_in_rw);
        let _ = br.read_line(&mut line);
        line
    });
    assert_eq!(wait_scout.await.unwrap().trim(), "SCOUT");

    let cancelled2 = st.scanner().stop_get_warp().await;
    assert!(!cancelled2.running);
    assert_eq!(cancelled2.stage, GetWarpStage::Cancelled);
    assert!(cancelled2.aborted);
    assert!(
        !st.scanner()
            .is_key_protected(&st.data().account.as_ref().unwrap().public_key)
    );
    assert!(
        !fake.requests().iter().any(|r| r.method == "POST" && r.path == "/tunnels"),
        "после отмены на этапе скана туннель создаваться не должен"
    );

    st.scanner().shutdown().await;
}

// B47–B50: отказы на всех этапах («аккаунт», «поиск» с утечкой секрета, «маскировка» без находок,
// «создание» с откатом временного аккаунта и неопределённый отказ с усыновлением), взаимоисключительность и shutdown.
async fn wait_get_warp_finished(rx: &mut mpsc::UnboundedReceiver<Value>) {
    loop {
        let ev = rx.recv().await.expect("событие get_warp_finished");
        if ev["reason"] == "get_warp_finished" && ev["resource"] == "freevpn.state" {
            break;
        }
    }
}

#[tokio::test]
async fn get_warp_failed_stages_cleanup_exclusivity_and_privacy() {
    let d = TmpDir::new("fv-gw-fail");
    std::fs::create_dir(d.join("data")).unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    fake.rule("GET", "/tunnels", 200, json!([]));

    let fetch_log = d.join("fetch.jsonl");
    let fake_fetch = d.join("fake-fetch.sh");
    // 1. Отказ на этапе account (HTTP 500 от Cloudflare).
    write_exec(
        &fake_fetch,
        "#!/bin/sh\nread -r _line\nprintf '{\"status\":500,\"headers\":{}}\\n{\"errors\":[{\"message\":\"cf down\"}]}\\n'\n",
    );
    let mod_dir = d.join("mod");
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":0}\\n'\n",
    );

    let core = Core::new(d.join("c.sock"), NAME.parse().unwrap());
    let store = awgm_store::load::<ModuleData>(
        d.join("data/freevpn.json"),
        DATA_SCHEMA_VERSION,
        |_| {},
    )
    .unwrap();
    let st = St::with_runtime(
        store,
        core,
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(Some(fake_fetch.clone()), None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(mod_dir.clone(), Duration::from_millis(150)),
    );

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    fake.on("POST", "/events", move |r| {
        let _ = ev_tx.send(r.body.clone());
    });

    st.scanner()
        .start_get_warp(st.clone(), GetWarpRequest::default(), 21, 7000)
        .await
        .unwrap();
    wait_get_warp_finished(&mut ev_rx).await;
    let s1 = st.scanner().get_warp_status();
    assert_eq!(s1.stage, GetWarpStage::Failed);
    assert_eq!(s1.failed_stage, Some(GetWarpStage::Account));
    assert_eq!(s1.error_code, "freevpn.upstream_error");
    assert!(!s1.running);

    // 2. Задаём аккаунт: 0 находок на всех масках -> отказ на стадии masking, аккаунт сохранён.
    let primary = sample_account("gw-f-prim", [91u8; 32]);
    let primary_priv = primary.private_key.clone();
    let primary_tok = primary.token.clone();
    let p_ins = primary.clone();
    st.update(move |data| {
        data.account = Some(p_ins);
        Ok(())
    })
    .await
    .unwrap();

    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.5:2408".into()],
                ..GetWarpRequest::default()
            },
            22,
            7100,
        )
        .await
        .unwrap();
    wait_get_warp_finished(&mut ev_rx).await;
    let s2 = st.scanner().get_warp_status();
    assert_eq!(s2.stage, GetWarpStage::Failed);
    assert_eq!(s2.failed_stage, Some(GetWarpStage::Masking));
    assert_eq!(s2.error_code, "freevpn.no_working_attempt");
    assert!(st.data().account.is_some());

    // 3. Приватность: ошибка движка, содержащая private_key, вычищается до записи в GetWarpStatus.
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        &format!(
            "#!/bin/sh\ncat >/dev/null\nprintf '{{\"type\":\"error\",\"message\":\"leak {primary_priv} {primary_tok}\"}}\\n'\nexit 1\n",
        ),
    );
    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.5:2408".into()],
                ..GetWarpRequest::default()
            },
            23,
            7200,
        )
        .await
        .unwrap();
    wait_get_warp_finished(&mut ev_rx).await;
    let s3 = st.scanner().get_warp_status();
    assert_eq!(s3.stage, GetWarpStage::Failed);
    assert_eq!(s3.failed_stage, Some(GetWarpStage::Search));
    assert!(!s3.error.contains(&primary_priv), "private_key утёк: {}", s3.error);
    assert!(!s3.error.contains(&primary_tok), "token утёк: {}", s3.error);
    assert!(s3.error.contains("<redacted>"), "ожидалась замена секрета: {}", s3.error);

    // 4. Отказ POST /tunnels (400) при reuse_account=false: временный аккаунт отзывается (DELETE),
    //    pending_create и pending_retire очищаются.
    write_exec(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-temp-drop\",\"token\":\"tok-temp-drop\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":204,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
            fetch_log.display(),
        ),
    );
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.6:2408\",\"handshake_ms\":12,\"ping_ms\":20,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":10}\\n'\n",
    );
    fake.rule(
        "POST",
        "/tunnels",
        400,
        json!({"code": "invalid_body", "message": "bad tunnel"}),
    );

    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.6:2408".into()],
                reuse_account: Some(false),
                ..GetWarpRequest::default()
            },
            24,
            7300,
        )
        .await
        .unwrap();
    wait_get_warp_finished(&mut ev_rx).await;
    let s4 = st.scanner().get_warp_status();
    assert_eq!(s4.stage, GetWarpStage::Failed);
    assert_eq!(s4.failed_stage, Some(GetWarpStage::Create));
    assert_eq!(
        s4.error, "bad tunnel",
        "человеческий текст ошибки не должен содержать префикс кода ядра: {}",
        s4.error
    );
    assert!(st.data().pending_create.is_none());
    assert!(st.data().pending_retire.is_empty());
    let fetch_calls = std::fs::read_to_string(&fetch_log).unwrap();
    assert!(
        fetch_calls.contains("\"method\":\"DELETE\"") && fetch_calls.contains("/reg/gw-temp-drop"),
        "временный аккаунт должен быть отозван после отказа POST /tunnels: {fetch_calls}"
    );

    // 5. Неопределённый отказ POST /tunnels (502), но туннель уже создан в ядре (переименованный):
    //    find_created_tunnel находит его по createdBy="freevpn" и завершает операцию успехом.
    let mut created_in_core: Value = core_tunnel();
    created_in_core["id"] = json!("t-amb222");
    created_in_core["name"] = json!("Renamed By User");
    created_in_core["backend"] = json!("kernel");
    created_in_core["createdBy"] = json!("freevpn");
    created_in_core["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
    created_in_core["peer"]["endpoint"] = json!("162.159.192.6:2408");
    created_in_core["endpoint"] = json!("162.159.192.6:2408");
    let called_post = Arc::new(AtomicBool::new(false));
    let fake_c = fake.clone();
    let tun_c = created_in_core.clone();
    fake.on("POST", "/tunnels", move |_| {
        if !called_post.swap(true, std::sync::atomic::Ordering::SeqCst) {
            fake_c.rule("GET", "/tunnels", 200, json!([tun_c]));
        }
    });
    fake.rule(
        "POST",
        "/tunnels",
        502,
        json!({"code": "unavailable", "message": "timeout"}),
    );

    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.6:2408".into()],
                reuse_account: Some(true),
                ..GetWarpRequest::default()
            },
            25,
            7400,
        )
        .await
        .unwrap();
    wait_get_warp_finished(&mut ev_rx).await;
    let s5 = st.scanner().get_warp_status();
    assert_eq!(s5.stage, GetWarpStage::Done);
    assert_eq!(
        s5.result.as_ref().map(|r| r.tunnel_id.as_str()),
        Some("t-amb222")
    );
    assert!(st.data().owned.contains(&"t-amb222".to_owned()));
    assert!(st.data().pending_create.is_none());

    // 6. Взаимоисключительность и изоляция stop: пока идёт get-warp, scan/find-junk/второй get-warp
    //    отклоняются scanner_busy без обращений к /tunnels, а stop_scan/stop_find_junk его не трогают.
    fake.rule("GET", "/tunnels", 200, json!([]));
    let busy_fifo = d.join("gw-busy.fifo");
    let st_mk = Command::new("mkfifo").arg(&busy_fifo).status().expect("mkfifo");
    assert!(st_mk.success());
    let busy_rw = OpenOptions::new().read(true).write(true).open(&busy_fifo).unwrap();
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        &format!(
            "#!/bin/sh\ncat >/dev/null\nprintf 'BUSY\\n' > '{}'\nprintf '{{\"type\":\"start\",\"total\":5}}\\n'\nexec sleep 30\n",
            busy_fifo.display(),
        ),
    );
    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.6:2408".into()],
                ..GetWarpRequest::default()
            },
            26,
            7500,
        )
        .await
        .unwrap();
    let wait_busy = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let mut br = BufReader::new(busy_rw);
        let _ = br.read_line(&mut line);
        line
    });
    assert_eq!(wait_busy.await.unwrap().trim(), "BUSY");

    let count_core = || {
        fake.requests()
            .into_iter()
            .filter(|r| r.path == "/tunnels" || r.path.starts_with("/ndms/"))
            .count()
    };
    let before = count_core();
    assert_eq!(
        st.scanner()
            .start_scan(st.clone(), ScanRequest::default(), 27, 7501)
            .await
            .unwrap_err()
            .code(),
        "freevpn.scanner_busy"
    );
    assert_eq!(
        st.scanner()
            .start_find_junk(st.clone(), FindJunkRequest::default(), 28, 7502)
            .await
            .unwrap_err()
            .code(),
        "freevpn.scanner_busy"
    );
    assert_eq!(
        st.scanner()
            .start_get_warp(st.clone(), GetWarpRequest::default(), 29, 7503)
            .await
            .unwrap_err()
            .code(),
        "freevpn.scanner_busy"
    );
    assert_eq!(count_core(), before, "при scanner_busy не должно быть вызовов ядра");

    // stop_scan и stop_find_junk не останавливают get-warp.
    let _ = st.scanner().stop_scan().await;
    let _ = st.scanner().stop_find_junk().await;
    assert!(st.scanner().get_warp_status().running);

    // Штатный shutdown останавливает get-warp и завершает дочерний awgm-warpscout.
    st.scanner().shutdown().await;
    assert!(!st.scanner().get_warp_status().running);
    assert_eq!(st.scanner().get_warp_status().stage, GetWarpStage::Cancelled);
}

struct PausedCoreState {
    tunnels: Value,
    post_tunnels: (u16, Value),
    last_post_body: Option<Value>,
    gate_get: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    gate_post: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    events_tx: mpsc::UnboundedSender<Value>,
}

#[derive(Clone)]
struct PausedCore(Arc<std::sync::Mutex<PausedCoreState>>);

impl PausedCore {
    async fn start(sock: &Path) -> (Self, mpsc::UnboundedReceiver<Value>) {
        let _ = std::fs::remove_file(sock);
        let listener = tokio::net::UnixListener::bind(sock).expect("bind paused core");
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let state = PausedCore(Arc::new(std::sync::Mutex::new(PausedCoreState {
            tunnels: json!([]),
            post_tunnels: (201, json!({"id": "t-gwlate"})),
            last_post_body: None,
            gate_get: None,
            gate_post: None,
            events_tx,
        })));
        let srv = state.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let srv = srv.clone();
                let svc = hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    let srv = srv.clone();
                    async move {
                        let method = req.method().as_str().to_owned();
                        let path = req.uri().path().to_owned();
                        let raw = req.into_body().collect().await.unwrap().to_bytes();
                        let body: Value = if raw.is_empty() {
                            Value::Null
                        } else {
                            serde_json::from_slice(&raw).unwrap_or(Value::Null)
                        };
                        if method == "POST" && path == "/events" {
                            let tx = srv.0.lock().unwrap().events_tx.clone();
                            let _ = tx.send(body);
                            return Ok::<_, std::convert::Infallible>(
                                hyper::Response::builder()
                                    .status(204)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap(),
                            );
                        }
                        if method == "GET" && path == "/tunnels" {
                            let gate = srv.0.lock().unwrap().gate_get.take();
                            if let Some((entered_tx, release_rx)) = gate {
                                let _ = entered_tx.send(());
                                let _ = release_rx.await;
                            }
                            let payload = srv.0.lock().unwrap().tunnels.clone();
                            return Ok(hyper::Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(payload.to_string())))
                                .unwrap());
                        }
                        if method == "POST" && path == "/tunnels" {
                            srv.0.lock().unwrap().last_post_body = Some(body);
                            let gate = srv.0.lock().unwrap().gate_post.take();
                            if let Some((entered_tx, release_rx)) = gate {
                                let _ = entered_tx.send(());
                                let _ = release_rx.await;
                            }
                            let (status, payload) = {
                                let mut srv = srv.0.lock().unwrap();
                                let (status, payload) = srv.post_tunnels.clone();
                                if status == 201 {
                                    let body = srv.last_post_body.clone().unwrap();
                                    let t = connected_tunnel(payload["id"].as_str().unwrap(), &body);
                                    srv.tunnels.as_array_mut().unwrap().push(t);
                                }
                                (status, payload)
                            };
                            return Ok(hyper::Response::builder()
                                .status(status)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(payload.to_string())))
                                .unwrap());
                        }
                        if method == "GET" && path == "/ndms/interfaces" {
                            return Ok(hyper::Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from("[]")))
                                .unwrap());
                        }
                        if method == "GET" && path == "/ndms/rci/show/ip/route" {
                            return Ok(hyper::Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from("[]")))
                                .unwrap());
                        }
                        Ok(hyper::Response::builder()
                            .status(404)
                            .header("content-type", "application/json")
                            .body(Full::new(Bytes::from(r#"{"code":"not_found","message":"nf"}"#)))
                            .unwrap())
                    }
                });
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), svc),
                );
            }
        });
        (state, events_rx)
    }

    fn set_tunnels(&self, tunnels: Value) {
        self.0.lock().unwrap().tunnels = tunnels;
    }

    fn set_post_tunnels(&self, status: u16, body: Value) {
        self.0.lock().unwrap().post_tunnels = (status, body);
    }

    fn last_post_body(&self) -> Option<Value> {
        self.0.lock().unwrap().last_post_body.clone()
    }

    fn pause_next_get_tunnels(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        self.0.lock().unwrap().gate_get = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    fn pause_next_post_tunnels(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        self.0.lock().unwrap().gate_post = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
    }
}

/// Туннель, созданный телом `body` и уже соединившийся со своим сервером.
/// Туннель из ответа ядра; проверка пройдена.
fn core_tunnel() -> Value {
    let mut t: Value =
        serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["check"]["state"] = json!("ok");
    t["check"]["settings"]["excludeColos"] = json!(["DME", "LED"]);
    t
}

fn connected_tunnel(id: &str, body: &Value) -> Value {
    let mut t: Value = core_tunnel();
    t["id"] = json!(id);
    t["createdBy"] = json!("freevpn");
    t["name"] = body["name"].clone();
    t["peer"]["endpoint"] = body["peer"]["endpoint"].clone();
    t["endpoint"] = body["peer"]["endpoint"].clone();
    t
}

async fn call_mod_http(sock: &Path, method: &str, path: &str, body: &Value) -> (u16, Value) {
    let stream = tokio::net::UnixStream::connect(sock).await.unwrap();
    let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(conn);
    let req = hyper::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header(HEADER_CORE_VERSION, VERSION)
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap();
    let resp = tx.send_request(req).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, json)
}

// B48: отмена временной регистрации туннеля на границе переноса лицензии гарантированно
// отзывает аккаунт в Cloudflare (`DELETE /reg/{id}`), а `shutdown()` дожидается
// незавершённой фоновой первичной регистрации до устойчивой записи на диск.
#[tokio::test]
async fn get_warp_temp_reg_cancel_boundary_and_shutdown_drains_in_flight() {
    let d = TmpDir::new("fv-gw-temp-shut");
    std::fs::create_dir(d.join("data")).unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    fake.rule("GET", "/tunnels", 200, json!([]));
    fake.rule("POST", "/tunnels", 201, json!({"id": "t-gwtmp2"}));

    let entered_fifo = d.join("temp-in.fifo");
    let release_fifo = d.join("temp-go.fifo");
    for fifo in [&entered_fifo, &release_fifo] {
        assert!(Command::new("mkfifo").arg(fifo).status().unwrap().success());
    }
    let entered_rw = OpenOptions::new().read(true).write(true).open(&entered_fifo).unwrap();
    let mut release_rw = OpenOptions::new().read(true).write(true).open(&release_fifo).unwrap();

    let fetch_log = d.join("temp-fetch.jsonl");
    let fake_fetch = d.join("fake-fetch-temp.sh");
    write_exec(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-temp-b1\",\"token\":\"tok-temp-b1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"PUT\"'*)\n    printf 'IN_PUT\\n' > '{}'\n    read -r _go < '{}'\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"GET\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":204,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
            fetch_log.display(),
            entered_fifo.display(),
            release_fifo.display(),
        ),
    );
    let mod_dir = d.join("mod");
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.6:2408\",\"handshake_ms\":12,\"ping_ms\":20,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":10}\\n'\n",
    );

    let mut primary = sample_account("gw-temp-prim", [92u8; 32]);
    primary.warp_plus = true;
    primary.account_type = "unlimited".to_owned();
    primary.license = "LIC-TEMP-BOUNDARY-1".to_owned();
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        ..ModuleData::default()
    };
    std::fs::write(
        d.join("data/freevpn.json"),
        serde_json::to_vec_pretty(&init).unwrap(),
    )
    .unwrap();

    let core = Core::new(d.join("c.sock"), NAME.parse().unwrap());
    let store = awgm_store::load::<ModuleData>(
        d.join("data/freevpn.json"),
        DATA_SCHEMA_VERSION,
        |_| {},
    )
    .unwrap();
    let st = St::with_runtime(
        store,
        core,
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(Some(fake_fetch), None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(mod_dir.clone(), Duration::from_millis(150)),
    );

    // 1. Запускаем get-warp с reuse_account=false: POST /reg проходит, PUT /account ждёт FIFO.
    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.6:2408".into()],
                reuse_account: Some(false),
                ..GetWarpRequest::default()
            },
            31,
            8000,
        )
        .await
        .unwrap();

    let wait_put = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let mut br = BufReader::new(entered_rw);
        let _ = br.read_line(&mut line);
        line
    });
    assert_eq!(wait_put.await.unwrap().trim(), "IN_PUT");

    // Отменяем на границе переноса лицензии: stop возвращается сразу, затем отпускаем PUT.
    let stopped = st.scanner().stop_get_warp().await;
    assert_eq!(stopped.stage, GetWarpStage::Cancelled);
    assert!(stopped.aborted);

    release_rw.write_all(b"GO\n").unwrap();
    release_rw.flush().unwrap();

    // shutdown() обязан дождаться фонового отзыва временной регистрации.
    st.scanner().shutdown().await;

    let logged = std::fs::read_to_string(&fetch_log).unwrap();
    assert!(
        logged.contains("\"method\":\"DELETE\"") && logged.contains("/reg/gw-temp-b1"),
        "временный аккаунт должен быть отозван после отмены на границе завершения: {logged}"
    );
    assert!(
        !fake
            .requests()
            .iter()
            .any(|r| r.method == "POST" && r.path == "/tunnels"),
        "POST /tunnels не должен вызываться после отмены"
    );

    // 2. shutdown() с in-flight первичной регистрацией ждёт её завершения и сохранения на диск.
    let d2 = TmpDir::new("fv-gw-shut-drain");
    std::fs::create_dir(d2.join("data")).unwrap();
    let fake2 = FakeCore::start(&d2.join("c.sock")).await;
    fake2.rule("GET", "/tunnels", 200, json!([]));
    let in2 = d2.join("p-in.fifo");
    let go2 = d2.join("p-go.fifo");
    for fifo in [&in2, &go2] {
        assert!(Command::new("mkfifo").arg(fifo).status().unwrap().success());
    }
    let in2_rw = OpenOptions::new().read(true).write(true).open(&in2).unwrap();
    let mut go2_rw = OpenOptions::new().read(true).write(true).open(&go2).unwrap();
    let fake_fetch2 = d2.join("fake-fetch-prim.sh");
    write_exec(
        &fake_fetch2,
        &format!(
            "#!/bin/sh\nread -r _line\nprintf 'IN_PRIM\\n' > '{}'\nread -r _go < '{}'\nprintf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-shut-prim\",\"token\":\"tok-shut-prim\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n",
            in2.display(),
            go2.display(),
        ),
    );
    let mod_dir2 = d2.join("mod");
    write_exec(
        &mod_dir2.join("bin/awgm-warpscout"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );
    let st2 = St::with_runtime(
        awgm_store::load::<ModuleData>(d2.join("data/freevpn.json"), DATA_SCHEMA_VERSION, |_| {})
            .unwrap(),
        Core::new(d2.join("c.sock"), NAME.parse().unwrap()),
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(Some(fake_fetch2), None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(mod_dir2, Duration::from_millis(150)),
    );

    st2.scanner()
        .start_get_warp(st2.clone(), GetWarpRequest::default(), 32, 8100)
        .await
        .unwrap();
    let wait_prim = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let mut br = BufReader::new(in2_rw);
        let _ = br.read_line(&mut line);
        line
    });
    assert_eq!(wait_prim.await.unwrap().trim(), "IN_PRIM");

    let rt_shut = st2.scanner().clone();
    let shut_task = tokio::spawn(async move {
        rt_shut.shutdown().await;
    });
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(
        !shut_task.is_finished(),
        "shutdown() обязан ждать завершения in-flight регистрации до выхода"
    );

    go2_rw.write_all(b"GO\n").unwrap();
    go2_rw.flush().unwrap();
    shut_task.await.unwrap();
    assert_eq!(
        st2.data().account.as_ref().map(|a| a.id.as_str()),
        Some("gw-shut-prim"),
        "in-flight первичная регистрация должна сохраниться на диск до возврата shutdown()"
    );
    assert!(st2.data().pending_register.is_none());
}

// B48: отмена во время регистрации `scan_account` и немедленный новый запуск координируют
// одну фоновую задачу без дублирования POST /reg; при уже занятом слоте дубль отзывается.
#[tokio::test]
async fn get_warp_scan_slot_in_flight_coordination_no_duplicate_or_overwrite() {
    let d = TmpDir::new("fv-gw-scan-coord");
    std::fs::create_dir(d.join("data")).unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let primary = sample_account("coord-prim", [93u8; 32]);
    let primary_pub = primary.public_key.clone();
    let mut own_tun: Value = core_tunnel();
    own_tun["id"] = json!("t-own333");
    own_tun["defaultRoute"] = json!(false);
    own_tun["createdBy"] = json!("freevpn");
    own_tun["publicKey"] = json!(primary_pub);
    own_tun["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
    fake.rule("GET", "/tunnels", 200, json!([own_tun]));
    fake.rule("POST", "/tunnels", 201, json!({"id": "t-gwcrd2"}));
    let (fake_c, own_c) = (fake.clone(), own_tun.clone());
    fake.on("POST", "/tunnels", move |r| {
        fake_c.rule("GET", "/tunnels", 200, json!([own_c, connected_tunnel("t-gwcrd2", &r.body)]));
    });

    let in_fifo = d.join("sc-in.fifo");
    let go_fifo = d.join("sc-go.fifo");
    for fifo in [&in_fifo, &go_fifo] {
        assert!(Command::new("mkfifo").arg(fifo).status().unwrap().success());
    }
    let in_rw = OpenOptions::new().read(true).write(true).open(&in_fifo).unwrap();
    let mut go_rw = OpenOptions::new().read(true).write(true).open(&go_fifo).unwrap();

    let reg_cnt = d.join("reg-cnt.txt");
    let fetch_log = d.join("coord-fetch.jsonl");
    let fake_fetch = d.join("fake-fetch-coord.sh");
    write_exec(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    c=$(cat '{}' 2>/dev/null || echo 0)\n    c=$((c+1))\n    echo \"$c\" > '{}'\n    if [ \"$c\" -eq 1 ]; then\n      printf 'IN_SCAN\\n' > '{}'\n      read -r _go < '{}'\n      printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-coord-1\",\"token\":\"tok-coord-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    else\n      printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"tun-coord-'\"$c\"'\",\"token\":\"tok-tun-'\"$c\"'\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    fi\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":204,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
            fetch_log.display(),
            reg_cnt.display(),
            reg_cnt.display(),
            in_fifo.display(),
            go_fifo.display(),
        ),
    );
    let mod_dir = d.join("mod");
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.7:2408\",\"handshake_ms\":10,\"ping_ms\":18,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":10}\\n'\n",
    );

    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        tunnel_accounts: vec![awgm_mod_freevpn::warp::TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-own333".into(),
            account: primary,
        }],
        owned: vec!["t-own333".into()],
        ..ModuleData::default()
    };
    std::fs::write(
        d.join("data/freevpn.json"),
        serde_json::to_vec_pretty(&init).unwrap(),
    )
    .unwrap();

    let st = St::with_runtime(
        awgm_store::load::<ModuleData>(d.join("data/freevpn.json"), DATA_SCHEMA_VERSION, |_| {})
            .unwrap(),
        Core::new(d.join("c.sock"), NAME.parse().unwrap()),
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(Some(fake_fetch), None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(mod_dir.clone(), Duration::from_millis(150)),
    );
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    fake.on("POST", "/events", move |r| {
        let _ = ev_tx.send(r.body.clone());
    });

    // 1. Первый запуск доходит до регистрации scan_account, отменяется; сразу стартует второй запуск.
    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.7:2408".into()],
                ..GetWarpRequest::default()
            },
            41,
            9000,
        )
        .await
        .unwrap();
    let wait_in = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let mut br = BufReader::new(in_rw);
        let _ = br.read_line(&mut line);
        line
    });
    assert_eq!(wait_in.await.unwrap().trim(), "IN_SCAN");

    let c1 = st.scanner().stop_get_warp().await;
    assert_eq!(c1.stage, GetWarpStage::Cancelled);
    assert!(
        st.scanner().is_operation_busy_for_account(),
        "пока фоновая регистрация scan_account не завершена, мутации аккаунта должны блокироваться"
    );

    // Немедленно запускаем вторую операцию ДО освобождения FIFO — она присоединяется к первой регистрации.
    // Точка синхронизации: ждём, пока второй запуск пройдёт `snapshot_with_routes`
    // (`GET /ndms/rci/show/ip/route`) и дойдёт до `start_or_join_registration`, до отпускания FIFO.
    let (route_tx, mut route_rx) = mpsc::unbounded_channel::<()>();
    fake.on("GET", "/ndms/rci/show/ip/route", move |_| {
        let _ = route_tx.send(());
    });
    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.7:2408".into()],
                ..GetWarpRequest::default()
            },
            42,
            9001,
        )
        .await
        .unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(5), route_rx.recv())
        .await
        .expect("второй запуск должен дойти до запроса маршрутов до отпускания FIFO");
    // Даём второму запуску завершить разбор ответа и войти в `start_or_join_registration`
    // (ветка после освобождения слота отдельно и детерминированно проверяется в
    // `get_warp_near_simultaneous_rechecks_disk_under_lock_primary_and_scan`).
    tokio::time::sleep(Duration::from_millis(30)).await;

    go_rw.write_all(b"GO\n").unwrap();
    go_rw.flush().unwrap();
    // Ждём завершения второго запуска (пропуская get_warp_finished от первого отменённого запуска).
    loop {
        wait_get_warp_finished(&mut ev_rx).await;
        if st.scanner().get_warp_status().run_id == 2 && !st.scanner().get_warp_status().running {
            break;
        }
    }
    let s2 = st.scanner().get_warp_status();
    assert_eq!(s2.stage, GetWarpStage::Done);
    assert_eq!(
        st.data().scan_account.as_ref().map(|a| a.id.as_str()),
        Some("scan-coord-1")
    );
    // Всего ровно 2 POST /reg: 1 для scan_account (общий на оба запуска) + 1 для temp-аккаунта туннеля.
    let cnt: u32 = std::fs::read_to_string(&reg_cnt).unwrap().trim().parse().unwrap();
    assert_eq!(
        cnt, 2,
        "ожидалась ровно одна регистрация scan_account + одна регистрация туннеля, без дубля"
    );

    // 2. Защита мутатора: если слот scan_account заполнился до записи, дубль не перезаписывает слот и отзывается.
    let d2 = TmpDir::new("fv-gw-scan-guard");
    std::fs::create_dir(d2.join("data")).unwrap();
    let fake2 = FakeCore::start(&d2.join("c.sock")).await;
    fake2.rule("GET", "/tunnels", 200, json!([own_tun]));
    let in2 = d2.join("sg-in.fifo");
    let go2 = d2.join("sg-go.fifo");
    for fifo in [&in2, &go2] {
        assert!(Command::new("mkfifo").arg(fifo).status().unwrap().success());
    }
    let in2_rw = OpenOptions::new().read(true).write(true).open(&in2).unwrap();
    let mut go2_rw = OpenOptions::new().read(true).write(true).open(&go2).unwrap();
    let log2 = d2.join("guard-fetch.jsonl");
    let fetch2 = d2.join("fake-fetch-guard.sh");
    write_exec(
        &fetch2,
        &format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf 'IN_GUARD\\n' > '{}'\n    read -r _go < '{}'\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-loser\",\"token\":\"tok-loser\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":204,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
            log2.display(),
            in2.display(),
            go2.display(),
        ),
    );
    let mod2 = d2.join("mod");
    write_exec(
        &mod2.join("bin/awgm-warpscout"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );
    std::fs::write(
        d2.join("data/freevpn.json"),
        serde_json::to_vec_pretty(&init).unwrap(),
    )
    .unwrap();
    let st2 = St::with_runtime(
        awgm_store::load::<ModuleData>(d2.join("data/freevpn.json"), DATA_SCHEMA_VERSION, |_| {})
            .unwrap(),
        Core::new(d2.join("c.sock"), NAME.parse().unwrap()),
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(Some(fetch2), None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(mod2, Duration::from_millis(150)),
    );
    st2.scanner()
        .start_get_warp(st2.clone(), GetWarpRequest::default(), 43, 9100)
        .await
        .unwrap();
    let wait_g = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let mut br = BufReader::new(in2_rw);
        let _ = br.read_line(&mut line);
        line
    });
    assert_eq!(wait_g.await.unwrap().trim(), "IN_GUARD");
    let _ = st2.scanner().stop_get_warp().await;

    // Заполняем слот scan_account до завершения фоновой задачи.
    let winner = sample_account("scan-winner", [94u8; 32]);
    st2.update(move |data| {
        data.scan_account = Some(winner);
        Ok(())
    })
    .await
    .unwrap();

    go2_rw.write_all(b"GO\n").unwrap();
    go2_rw.flush().unwrap();
    st2.scanner().shutdown().await;

    assert_eq!(
        st2.data().scan_account.as_ref().map(|a| a.id.as_str()),
        Some("scan-winner"),
        "уже заполненный слот scan_account не должен перезаписываться"
    );
    let calls2 = std::fs::read_to_string(&log2).unwrap();
    assert!(
        calls2.contains("\"method\":\"DELETE\"") && calls2.contains("/reg/scan-loser"),
        "проигравшая регистрация scan_account должна быть отозвана в Cloudflare: {calls2}"
    );
    st.scanner().shutdown().await;
}

// B47, B48: отмена во время отправленного `POST /tunnels` (с `"enabled": true`) не блокирует
// `stop_get_warp`, сохраняет созданный (в т.ч. при неопределённом 502) объект без потери,
// а при точном отказе ядра очищает `pendingCreate` и отзывает временную регистрацию.
#[tokio::test]
async fn get_warp_cancel_during_in_flight_core_create_preserves_object_and_reconciles() {
    let d = TmpDir::new("fv-gw-create-cancel");
    std::fs::create_dir(d.join("data")).unwrap();
    let (core_srv, mut ev_rx) = PausedCore::start(&d.join("c.sock")).await;

    let fetch_log = d.join("create-cancel-fetch.jsonl");
    let fake_fetch = d.join("fake-fetch-cc.sh");
    write_exec(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-cc-temp\",\"token\":\"tok-cc-temp\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":204,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
            fetch_log.display(),
        ),
    );
    let mod_dir = d.join("mod");
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.6:2408\",\"handshake_ms\":12,\"ping_ms\":20,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":10}\\n'\n",
    );

    let primary = sample_account("cc-prim", [95u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        ..ModuleData::default()
    };
    std::fs::write(
        d.join("data/freevpn.json"),
        serde_json::to_vec_pretty(&init).unwrap(),
    )
    .unwrap();

    let st = St::with_runtime(
        awgm_store::load::<ModuleData>(d.join("data/freevpn.json"), DATA_SCHEMA_VERSION, |_| {})
            .unwrap(),
        Core::new(d.join("c.sock"), NAME.parse().unwrap()),
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(Some(fake_fetch), None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(mod_dir, Duration::from_millis(150)),
    );

    // 1. Отмена во время зависшего POST /tunnels -> stop возвращается сразу; затем ядро даёт 201.
    core_srv.set_post_tunnels(201, json!({"id": "t-gwlate"}));
    let (post_in_1, post_go_1) = core_srv.pause_next_post_tunnels();
    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.6:2408".into()],
                reuse_account: Some(true),
                ..GetWarpRequest::default()
            },
            51,
            9500,
        )
        .await
        .unwrap();
    post_in_1.await.unwrap();
    assert_eq!(core_srv.last_post_body().unwrap()["enabled"], true);

    let stopped1 = st.scanner().stop_get_warp().await;
    assert_eq!(stopped1.stage, GetWarpStage::Cancelled);
    assert!(stopped1.aborted);
    assert!(
        st.scanner().is_operation_busy_for_account(),
        "пока POST /tunnels в полёте, новые операции должны блокироваться"
    );
    assert_eq!(
        st.scanner()
            .start_get_warp(st.clone(), GetWarpRequest::default(), 52, 9501)
            .await
            .unwrap_err()
            .code(),
        "freevpn.scanner_busy"
    );

    post_go_1.send(()).unwrap();
    loop {
        let ev = ev_rx.recv().await.unwrap();
        if ev["reason"] == "apply_create" {
            break;
        }
    }
    // Ждём завершения late_result обновления: созданный туннель переводит итог в `done` без `aborted`.
    loop {
        let st_gw = st.scanner().get_warp_status();
        if st_gw.result.as_ref().map(|r| r.tunnel_id.as_str()) == Some("t-gwlate")
            && !st.scanner().is_operation_busy_for_account()
        {
            assert_eq!(
                st_gw.stage,
                GetWarpStage::Done,
                "если POST /tunnels успел создать туннель, итог обязан стать done"
            );
            assert!(!st_gw.aborted);
            assert!(!st_gw.running);
            assert_eq!(st_gw.step, 4);
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(st.data().owned.contains(&"t-gwlate".to_owned()));
    assert!(st.data().pending_create.is_none());

    // 2. Отмена во время POST /tunnels, затем ядро отвечает 502 (неопределённо), но туннель создан
    //    (с переименованным именем и createdBy="freevpn") — фоновая задача усыновляет его без потери.
    let mut amb_tun: Value = core_tunnel();
    amb_tun["id"] = json!("t-gwamb2");
    amb_tun["name"] = json!("Renamed In Core");
    amb_tun["backend"] = json!("kernel");
    amb_tun["createdBy"] = json!("freevpn");
    amb_tun["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
    amb_tun["peer"]["endpoint"] = json!("162.159.192.6:2408");

    core_srv.set_tunnels(json!([]));
    core_srv.set_post_tunnels(502, json!({"code": "unavailable", "message": "timeout"}));
    let (post_in_2, post_go_2) = core_srv.pause_next_post_tunnels();
    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.6:2408".into()],
                reuse_account: Some(false),
                ..GetWarpRequest::default()
            },
            53,
            9600,
        )
        .await
        .unwrap();
    post_in_2.await.unwrap();
    let stopped2 = st.scanner().stop_get_warp().await;
    assert_eq!(stopped2.stage, GetWarpStage::Cancelled);

    core_srv.set_tunnels(json!([amb_tun]));
    post_go_2.send(()).unwrap();
    loop {
        let ev = ev_rx.recv().await.unwrap();
        if ev["reason"] == "apply_create" {
            break;
        }
    }
    loop {
        let st_gw = st.scanner().get_warp_status();
        if st_gw.result.as_ref().map(|r| r.tunnel_id.as_str()) == Some("t-gwamb2")
            && !st.scanner().is_operation_busy_for_account()
        {
            assert_eq!(
                st_gw.stage,
                GetWarpStage::Done,
                "усыновлённый после 502 туннель обязан перевести итог в done"
            );
            assert!(!st_gw.aborted);
            assert!(!st_gw.running);
            assert_eq!(st_gw.step, 4);
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(st.data().owned.contains(&"t-gwamb2".to_owned()));
    assert!(st.data().pending_create.is_none());

    // 3. Отмена во время POST /tunnels при точном отказе 400 -> pendingCreate очищается, temp-аккаунт отзывается.
    core_srv.set_tunnels(json!([]));
    core_srv.set_post_tunnels(400, json!({"code": "invalid_body", "message": "bad"}));
    let (post_in_3, post_go_3) = core_srv.pause_next_post_tunnels();
    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.6:2408".into()],
                reuse_account: Some(false),
                ..GetWarpRequest::default()
            },
            54,
            9700,
        )
        .await
        .unwrap();
    post_in_3.await.unwrap();
    let stopped3 = st.scanner().stop_get_warp().await;
    assert_eq!(stopped3.stage, GetWarpStage::Cancelled);

    post_go_3.send(()).unwrap();
    st.scanner().shutdown().await;
    let st3 = st.scanner().get_warp_status();
    assert_eq!(st3.stage, GetWarpStage::Cancelled);
    assert!(st3.aborted);
    assert!(st3.result.is_none());
    assert!(st.data().pending_create.is_none());
    assert!(st.data().pending_retire.is_empty());
    let calls = std::fs::read_to_string(&fetch_log).unwrap();
    assert!(
        calls.contains("\"method\":\"DELETE\"") && calls.contains("/reg/gw-cc-temp"),
        "при отказе POST /tunnels после отмены временная регистрация должна отзываться: {calls}"
    );
}

// Защита ключей при сетевой подготовке ручных `start_scan` / `start_find_junk` без удержания
// `op_lock` поверх сети: мутации аккаунта получают 409 `freevpn.key_in_use`, а `POST /config`
// (берущий `op_lock`) и `/export` не блокируются.
#[tokio::test]
async fn scanner_start_preparation_protects_keys_without_holding_op_lock() {
    let d = TmpDir::new("fv-sc-prep-lock");
    std::fs::create_dir(d.join("data")).unwrap();
    let (core_srv, _ev_rx) = PausedCore::start(&d.join("c.sock")).await;

    let mod_dir = d.join("mod");
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":0,\"elapsed_ms\":5}\\n'\n",
    );
    let primary = sample_account("prep-prim", [96u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        ..ModuleData::default()
    };
    std::fs::write(
        d.join("data/freevpn.json"),
        serde_json::to_vec_pretty(&init).unwrap(),
    )
    .unwrap();

    let st = St::with_runtime(
        awgm_store::load::<ModuleData>(d.join("data/freevpn.json"), DATA_SCHEMA_VERSION, |_| {})
            .unwrap(),
        Core::new(d.join("c.sock"), NAME.parse().unwrap()),
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(None, None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(mod_dir, Duration::from_millis(150)),
    );

    let mod_sock = d.join("m.sock");
    let listener = tokio::net::UnixListener::bind(&mod_sock).unwrap();
    let app = awgm_mod_freevpn::api::router(st.clone());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. Ручной start_scan зависает на сетевом GET /tunnels.
    let (get_in_1, get_go_1) = core_srv.pause_next_get_tunnels();
    let st_s = st.clone();
    let scan_task = tokio::spawn(async move {
        st_s.scanner()
            .start_scan(
                st_s.clone(),
                ScanRequest {
                    endpoints: vec!["162.159.192.5:2408".into()],
                    ..ScanRequest::default()
                },
                61,
                10_000,
            )
            .await
    });
    get_in_1.await.unwrap();

    // Во время подготовки `/state` уже показывает `running: true, stage: "preparing"`.
    let (s_st1, st_body1) = call_mod_http(&mod_sock, "GET", "/api/m/freevpn/state", &json!({})).await;
    assert_eq!(s_st1, 200);
    assert_eq!(st_body1["scanner"]["running"], true);
    assert_eq!(st_body1["scanner"]["stage"], "preparing");

    // `op_lock` НЕ удерживается поверх сети: `POST /config` (берущий op_lock) и `/export` отвечают сразу 200.
    let (s_cfg, _) = call_mod_http(
        &mod_sock,
        "POST",
        "/api/m/freevpn/config",
        &json!({"scanInterface": ""}),
    )
    .await;
    assert_eq!(s_cfg, 200, "op_lock не должен удерживаться во время сетевой подготовки скана");
    let (s_exp, _) = call_mod_http(
        &mod_sock,
        "POST",
        "/api/m/freevpn/export",
        &json!({"endpoint": "162.159.192.5:2408", "protocol": "awg"}),
    )
    .await;
    assert_eq!(s_exp, 200);

    // Все мутации аккаунта и создание с reuseAccount=true отклоняются 409 key_in_use.
    for (path, body) in [
        ("/api/m/freevpn/account/register", json!({"force": true})),
        (
            "/api/m/freevpn/account/import",
            json!({"raw": format!("[Interface]\nPrivateKey = {}\nAddress = 172.16.0.2/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\nEndpoint = 162.159.192.1:2408\n", primary.private_key)}),
        ),
        ("/api/m/freevpn/account/license", json!({"license": "XXXX-YYYY-ZZZZ"})),
        ("/api/m/freevpn/account/address", json!({"address": "172.16.0.9"})),
        ("/api/m/freevpn/account/delete", json!({})),
        (
            "/api/m/freevpn/apply",
            json!({"action": "create", "mode": "kernel", "endpoint": "162.159.192.5:2408", "protocol": "awg", "reuseAccount": true}),
        ),
    ] {
        let (code, resp) = call_mod_http(&mod_sock, "POST", path, &body).await;
        assert_eq!(
            code, 409,
            "ожидался 409 на {path} во время подготовки скана, получено {code}: {resp}"
        );
        assert_eq!(resp["code"], "freevpn.key_in_use", "{path}: {resp}");
    }

    get_go_1.send(()).unwrap();
    let started = scan_task.await.unwrap().unwrap();
    assert!(started.running);
    let _ = st.scanner().stop_scan().await;

    // 2. Аналогичная защита ключа во время сетевой подготовки `start_find_junk`.
    let (get_in_2, get_go_2) = core_srv.pause_next_get_tunnels();
    let st_f = st.clone();
    let fj_task = tokio::spawn(async move {
        st_f.scanner()
            .start_find_junk(
                st_f.clone(),
                FindJunkRequest {
                    i1_profile: "none".to_owned(),
                    max_attempts: 1,
                    per_subnet: 1,
                    ..FindJunkRequest::default()
                },
                62,
                10_100,
            )
            .await
    });
    get_in_2.await.unwrap();
    let (s_st2, st_body2) = call_mod_http(&mod_sock, "GET", "/api/m/freevpn/state", &json!({})).await;
    assert_eq!(s_st2, 200);
    assert_eq!(st_body2["findJunk"]["running"], true);
    assert_eq!(st_body2["findJunk"]["stage"], "preparing");

    let (s_del, del_body) =
        call_mod_http(&mod_sock, "POST", "/api/m/freevpn/account/delete", &json!({})).await;
    assert_eq!(s_del, 409);
    assert_eq!(del_body["code"], "freevpn.key_in_use");

    get_go_2.send(()).unwrap();
    let fj_started = fj_task.await.unwrap().unwrap();
    assert!(fj_started.running);
    let _ = st.scanner().stop_find_junk().await;

    st.scanner().shutdown().await;
    server.abort();
}

// Регрессия п. 1: второй запуск успевает прочитать устаревший `st.data()` до записи на диск,
// затем задерживается на `GET /tunnels`, пока первый запуск завершает регистрацию и освобождает
// in-flight слот. Под замком `start_or_join_registration` повторно проверяет диск и не шлёт
// лишние `POST /reg` и `DELETE` — проверяем и для `scanAccount`, и для основного `account`.
#[tokio::test]
async fn get_warp_near_simultaneous_rechecks_disk_under_lock_primary_and_scan() {
    // 1. Слот `scanAccount`.
    {
        let d = TmpDir::new("fv-race-scan");
        std::fs::create_dir(d.join("data")).unwrap();
        let (core_srv, mut ev_rx) = PausedCore::start(&d.join("c.sock")).await;
        let primary = sample_account("race-p1", [97u8; 32]);
        let primary_pub = primary.public_key.clone();
        let mut own_tun: Value = core_tunnel();
        own_tun["id"] = json!("t-raceaa");
        own_tun["defaultRoute"] = json!(false);
        own_tun["createdBy"] = json!("freevpn");
        own_tun["publicKey"] = json!(primary_pub);
        own_tun["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
        core_srv.set_tunnels(json!([own_tun]));
        core_srv.set_post_tunnels(201, json!({"id": "t-raceab"}));

        let in_fifo = d.join("in.fifo");
        let go_fifo = d.join("go.fifo");
        for fifo in [&in_fifo, &go_fifo] {
            assert!(Command::new("mkfifo").arg(fifo).status().unwrap().success());
        }
        let in_rw = OpenOptions::new().read(true).write(true).open(&in_fifo).unwrap();
        let mut go_rw = OpenOptions::new().read(true).write(true).open(&go_fifo).unwrap();

        let fetch_log = d.join("fetch.jsonl");
        let reg_cnt = d.join("cnt.txt");
        let fake_fetch = d.join("fetch.sh");
        write_exec(
            &fake_fetch,
            &format!(
                "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    c=$(cat '{}' 2>/dev/null || echo 0)\n    c=$((c+1))\n    echo \"$c\" > '{}'\n    if [ \"$c\" -eq 1 ]; then\n      printf 'IN\\n' > '{}'\n      read -r _go < '{}'\n      printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-race-1\",\"token\":\"tok-sr-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    else\n      printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"tun-race-'\"$c\"'\",\"token\":\"tok-tr-'\"$c\"'\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    fi\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":204,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
                fetch_log.display(),
                reg_cnt.display(),
                reg_cnt.display(),
                in_fifo.display(),
                go_fifo.display(),
            ),
        );
        let mod_dir = d.join("mod");
        write_exec(
            &mod_dir.join("bin/awgm-warpscout"),
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.7:2408\",\"handshake_ms\":10,\"ping_ms\":18,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":10}\\n'\n",
        );

        let init = ModuleData {
            schema: DATA_SCHEMA_VERSION,
            account: Some(primary.clone()),
            tunnel_accounts: vec![awgm_mod_freevpn::warp::TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-raceaa".into(),
                account: primary,
            }],
            owned: vec!["t-raceaa".into()],
            ..ModuleData::default()
        };
        std::fs::write(d.join("data/freevpn.json"), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
        let st = St::with_runtime(
            awgm_store::load::<ModuleData>(d.join("data/freevpn.json"), DATA_SCHEMA_VERSION, |_| {})
                .unwrap(),
            Core::new(d.join("c.sock"), NAME.parse().unwrap()),
            Arc::new(AtomicBool::new(true)),
            FetchClient::new(Some(fake_fetch), None),
            Arc::new(AtomicBool::new(false)),
            ScannerRuntime::with_kill_grace(mod_dir, Duration::from_millis(150)),
        );

        st.scanner()
            .start_get_warp(
                st.clone(),
                GetWarpRequest {
                    endpoints: vec!["162.159.192.7:2408".into()],
                    ..GetWarpRequest::default()
                },
                1,
                11_000,
            )
            .await
            .unwrap();
        let wait_in = tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            let _ = BufReader::new(in_rw).read_line(&mut line);
            line
        });
        assert_eq!(wait_in.await.unwrap().trim(), "IN");
        let _ = st.scanner().stop_get_warp().await;

        // Второй запуск читает `data.scan_account == None` и останавливается на `GET /tunnels`.
        let (get_in, get_go) = core_srv.pause_next_get_tunnels();
        st.scanner()
            .start_get_warp(
                st.clone(),
                GetWarpRequest {
                    endpoints: vec!["162.159.192.7:2408".into()],
                    ..GetWarpRequest::default()
                },
                2,
                11_001,
            )
            .await
            .unwrap();
        get_in.await.unwrap();

        // Пока второй запуск ждёт на `GET /tunnels`, первый завершает запись `scan_account` и освобождает слот!
        go_rw.write_all(b"GO\n").unwrap();
        go_rw.flush().unwrap();
        while st.data().scan_account.is_none() || st.scanner().is_reg_in_flight() {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            st.data().scan_account.as_ref().map(|a| a.id.as_str()),
            Some("scan-race-1")
        );

        // Отпускаем второй запуск: он приходит в `start_or_join_registration` с устаревшим `data`
        // и свободным слотом, но под замком перечитывает диск -> ровно 2 POST /reg, 0 DELETE.
        get_go.send(()).unwrap();
        loop {
            wait_get_warp_finished(&mut ev_rx).await;
            if st.scanner().get_warp_status().run_id == 2 && !st.scanner().get_warp_status().running
            {
                break;
            }
        }
        assert_eq!(st.scanner().get_warp_status().stage, GetWarpStage::Done);
        let cnt: u32 = std::fs::read_to_string(&reg_cnt).unwrap().trim().parse().unwrap();
        assert_eq!(cnt, 2, "ожидался 1 POST /reg для scanAccount + 1 для туннеля");
        let log_txt = std::fs::read_to_string(&fetch_log).unwrap();
        assert!(
            !log_txt.contains("\"method\":\"DELETE\""),
            "лишних DELETE быть не должно: {log_txt}"
        );
        st.scanner().shutdown().await;
    }

    // 2. Основной слот `account`.
    {
        let d = TmpDir::new("fv-race-prim");
        std::fs::create_dir(d.join("data")).unwrap();
        let (core_srv, mut ev_rx) = PausedCore::start(&d.join("c.sock")).await;
        core_srv.set_tunnels(json!([]));
        core_srv.set_post_tunnels(201, json!({"id": "t-racepa"}));

        let in_fifo = d.join("in.fifo");
        let go_fifo = d.join("go.fifo");
        for fifo in [&in_fifo, &go_fifo] {
            assert!(Command::new("mkfifo").arg(fifo).status().unwrap().success());
        }
        let in_rw = OpenOptions::new().read(true).write(true).open(&in_fifo).unwrap();
        let mut go_rw = OpenOptions::new().read(true).write(true).open(&go_fifo).unwrap();

        let fetch_log = d.join("fetch.jsonl");
        let reg_cnt = d.join("cnt.txt");
        let fake_fetch = d.join("fetch.sh");
        write_exec(
            &fake_fetch,
            &format!(
                "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    c=$(cat '{}' 2>/dev/null || echo 0)\n    c=$((c+1))\n    echo \"$c\" > '{}'\n    if [ \"$c\" -eq 1 ]; then\n      printf 'IN\\n' > '{}'\n      read -r _go < '{}'\n    fi\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"prim-race-'\"$c\"'\",\"token\":\"tok-pr-'\"$c\"'\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":204,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
                fetch_log.display(),
                reg_cnt.display(),
                reg_cnt.display(),
                in_fifo.display(),
                go_fifo.display(),
            ),
        );
        let mod_dir = d.join("mod");
        write_exec(
            &mod_dir.join("bin/awgm-warpscout"),
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.7:2408\",\"handshake_ms\":10,\"ping_ms\":18,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":10}\\n'\n",
        );

        std::fs::write(
            d.join("data/freevpn.json"),
            serde_json::to_vec_pretty(&ModuleData::default()).unwrap(),
        )
        .unwrap();
        let st = St::with_runtime(
            awgm_store::load::<ModuleData>(d.join("data/freevpn.json"), DATA_SCHEMA_VERSION, |_| {})
                .unwrap(),
            Core::new(d.join("c.sock"), NAME.parse().unwrap()),
            Arc::new(AtomicBool::new(true)),
            FetchClient::new(Some(fake_fetch), None),
            Arc::new(AtomicBool::new(false)),
            ScannerRuntime::with_kill_grace(mod_dir, Duration::from_millis(150)),
        );

        st.scanner()
            .start_get_warp(
                st.clone(),
                GetWarpRequest {
                    endpoints: vec!["162.159.192.7:2408".into()],
                    ..GetWarpRequest::default()
                },
                3,
                11_100,
            )
            .await
            .unwrap();
        let wait_in = tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            let _ = BufReader::new(in_rw).read_line(&mut line);
            line
        });
        assert_eq!(wait_in.await.unwrap().trim(), "IN");
        let _ = st.scanner().stop_get_warp().await;

        // Второй запуск читает `data.account == None` и останавливается на `GET /tunnels`.
        let (get_in, get_go) = core_srv.pause_next_get_tunnels();
        st.scanner()
            .start_get_warp(
                st.clone(),
                GetWarpRequest {
                    endpoints: vec!["162.159.192.7:2408".into()],
                    ..GetWarpRequest::default()
                },
                4,
                11_101,
            )
            .await
            .unwrap();
        get_in.await.unwrap();

        go_rw.write_all(b"GO\n").unwrap();
        go_rw.flush().unwrap();
        while st.data().account.is_none() || st.scanner().is_reg_in_flight() {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            st.data().account.as_ref().map(|a| a.id.as_str()),
            Some("prim-race-1")
        );

        get_go.send(()).unwrap();
        loop {
            wait_get_warp_finished(&mut ev_rx).await;
            if st.scanner().get_warp_status().run_id == 2 && !st.scanner().get_warp_status().running
            {
                break;
            }
        }
        assert_eq!(st.scanner().get_warp_status().stage, GetWarpStage::Done);
        let cnt: u32 = std::fs::read_to_string(&reg_cnt).unwrap().trim().parse().unwrap();
        assert_eq!(cnt, 1, "ожидался ровно 1 POST /reg для основного аккаунта (и reuse для туннеля)");
        let log_txt = std::fs::read_to_string(&fetch_log).unwrap();
        assert!(
            !log_txt.contains("\"method\":\"DELETE\""),
            "лишних DELETE для основного аккаунта быть не должно: {log_txt}"
        );
        st.scanner().shutdown().await;
    }
}

// Регрессия п. 2 и п. 6:
// - в «Получить WARP» `pendingCreate` пишется на диск сразу после `POST /reg` (ДО `PUT /account`);
// - при регистрации `scanAccount` `pendingRegister` пишется на диск сразу после `POST /reg` (ДО `PATCH`);
// - при отказе `POST /tunnels` + неудачном `DELETE` токен временного аккаунта попадает в `pendingRetire` на диске.
#[tokio::test]
async fn get_warp_and_scan_account_persist_immediately_and_failed_delete_queues_retire() {
    // 1. `get-warp`: проверяем `pendingCreate` на диске во время паузы на `PUT /account`,
    //    затем `POST /tunnels` 400 + `DELETE` 503 -> токен переносится в `pendingRetire` на диске.
    {
        let d = TmpDir::new("fv-persist-gw");
        std::fs::create_dir(d.join("data")).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        fake.rule("GET", "/tunnels", 200, json!([]));
        fake.rule(
            "POST",
            "/tunnels",
            400,
            json!({"code": "invalid_body", "message": "create rejected"}),
        );

        let put_in = d.join("put-in.fifo");
        let put_go = d.join("put-go.fifo");
        for fifo in [&put_in, &put_go] {
            assert!(Command::new("mkfifo").arg(fifo).status().unwrap().success());
        }
        let put_in_rw = OpenOptions::new().read(true).write(true).open(&put_in).unwrap();
        let mut put_go_rw = OpenOptions::new().read(true).write(true).open(&put_go).unwrap();

        let fake_fetch = d.join("fetch.sh");
        write_exec(
            &fake_fetch,
            &format!(
                "#!/bin/sh\nread -r line\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-disk-1\",\"token\":\"tok-disk-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"PUT\"'*)\n    printf 'IN_PUT\\n' > '{}'\n    read -r _go < '{}'\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"GET\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":503,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
                put_in.display(),
                put_go.display(),
            ),
        );
        let mod_dir = d.join("mod");
        write_exec(
            &mod_dir.join("bin/awgm-warpscout"),
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.6:2408\",\"handshake_ms\":12,\"ping_ms\":20,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":10}\\n'\n",
        );

        let mut primary = sample_account("disk-prim", [98u8; 32]);
        primary.warp_plus = true;
        primary.account_type = "unlimited".to_owned();
        primary.license = "LIC-DISK-CHECK".to_owned();
        let init = ModuleData {
            schema: DATA_SCHEMA_VERSION,
            account: Some(primary),
            ..ModuleData::default()
        };
        let data_path = d.join("data/freevpn.json");
        std::fs::write(&data_path, serde_json::to_vec_pretty(&init).unwrap()).unwrap();

        let st = St::with_runtime(
            awgm_store::load::<ModuleData>(data_path.clone(), DATA_SCHEMA_VERSION, |_| {}).unwrap(),
            Core::new(d.join("c.sock"), NAME.parse().unwrap()),
            Arc::new(AtomicBool::new(true)),
            FetchClient::new(Some(fake_fetch), None),
            Arc::new(AtomicBool::new(false)),
            ScannerRuntime::with_kill_grace(mod_dir, Duration::from_millis(150)),
        );
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        fake.on("POST", "/events", move |r| {
            let _ = ev_tx.send(r.body.clone());
        });

        st.scanner()
            .start_get_warp(
                st.clone(),
                GetWarpRequest {
                    endpoints: vec!["162.159.192.6:2408".into()],
                    reuse_account: Some(false),
                    ..GetWarpRequest::default()
                },
                5,
                12_000,
            )
            .await
            .unwrap();

        let wait_put = tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            let _ = BufReader::new(put_in_rw).read_line(&mut line);
            line
        });
        assert_eq!(wait_put.await.unwrap().trim(), "IN_PUT");

        // На момент `PUT /account` регистрация УЖЕ записана на диск в `pendingCreate`.
        let on_disk_mid: ModuleData =
            serde_json::from_slice(&std::fs::read(&data_path).unwrap()).unwrap();
        let pc = on_disk_mid
            .pending_create
            .expect("pendingCreate обязан быть на диске сразу после POST /reg, до переноса лицензии");
        assert_eq!(pc.account.id, "gw-disk-1");
        assert_eq!(pc.account.token, "tok-disk-1");

        put_go_rw.write_all(b"GO\n").unwrap();
        put_go_rw.flush().unwrap();
        wait_get_warp_finished(&mut ev_rx).await;
        st.scanner().shutdown().await;

        // После 400 от `POST /tunnels` и 503 от `DELETE` токен обязан оказаться в `pendingRetire`.
        let on_disk_end: ModuleData =
            serde_json::from_slice(&std::fs::read(&data_path).unwrap()).unwrap();
        assert!(on_disk_end.pending_create.is_none());
        assert!(
            on_disk_end
                .pending_retire
                .iter()
                .any(|a| a.id == "gw-disk-1" && a.token == "tok-disk-1"),
            "при сбое DELETE временный аккаунт обязан попасть в pendingRetire: {:?}",
            on_disk_end.pending_retire
        );
    }

    // 2. `scanAccount`: `pendingRegister` записывается на диск сразу после `POST /reg`, ДО `PATCH`.
    {
        let d = TmpDir::new("fv-persist-scan");
        std::fs::create_dir(d.join("data")).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        let primary = sample_account("sc-disk-p", [99u8; 32]);
        let mut own_tun: Value = core_tunnel();
        own_tun["id"] = json!("t-scdisk");
        own_tun["defaultRoute"] = json!(false);
        own_tun["createdBy"] = json!("freevpn");
        own_tun["publicKey"] = json!(primary.public_key);
        own_tun["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
        fake.rule("GET", "/tunnels", 200, json!([own_tun]));

        let patch_in = d.join("patch-in.fifo");
        let patch_go = d.join("patch-go.fifo");
        for fifo in [&patch_in, &patch_go] {
            assert!(Command::new("mkfifo").arg(fifo).status().unwrap().success());
        }
        let patch_in_rw = OpenOptions::new().read(true).write(true).open(&patch_in).unwrap();
        let mut patch_go_rw = OpenOptions::new().read(true).write(true).open(&patch_go).unwrap();

        let fake_fetch = d.join("fetch.sh");
        write_exec(
            &fake_fetch,
            &format!(
                "#!/bin/sh\nread -r line\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-disk-1\",\"token\":\"tok-sd-1\",\"warp_enabled\":false,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"PATCH\"'*)\n    printf 'IN_PATCH\\n' > '{}'\n    read -r _go < '{}'\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-disk-1\",\"token\":\"tok-sd-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\nesac\n",
                patch_in.display(),
                patch_go.display(),
            ),
        );
        let mod_dir = d.join("mod");
        write_exec(
            &mod_dir.join("bin/awgm-warpscout"),
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
        );

        let init = ModuleData {
            schema: DATA_SCHEMA_VERSION,
            account: Some(primary.clone()),
            tunnel_accounts: vec![awgm_mod_freevpn::warp::TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-scdisk".into(),
                account: primary,
            }],
            owned: vec!["t-scdisk".into()],
            ..ModuleData::default()
        };
        let data_path = d.join("data/freevpn.json");
        std::fs::write(&data_path, serde_json::to_vec_pretty(&init).unwrap()).unwrap();

        let st = St::with_runtime(
            awgm_store::load::<ModuleData>(data_path.clone(), DATA_SCHEMA_VERSION, |_| {}).unwrap(),
            Core::new(d.join("c.sock"), NAME.parse().unwrap()),
            Arc::new(AtomicBool::new(true)),
            FetchClient::new(Some(fake_fetch), None),
            Arc::new(AtomicBool::new(false)),
            ScannerRuntime::with_kill_grace(mod_dir, Duration::from_millis(150)),
        );

        let st_run = st.clone();
        let scan_task = tokio::spawn(async move {
            st_run
                .scanner()
                .start_scan(
                    st_run.clone(),
                    ScanRequest {
                        endpoints: vec!["162.159.192.6:2408".into()],
                        ..ScanRequest::default()
                    },
                    6,
                    12_100,
                )
                .await
        });
        let wait_patch = tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            let _ = BufReader::new(patch_in_rw).read_line(&mut line);
            line
        });
        assert_eq!(wait_patch.await.unwrap().trim(), "IN_PATCH");

        let on_disk_mid: ModuleData =
            serde_json::from_slice(&std::fs::read(&data_path).unwrap()).unwrap();
        let pr = on_disk_mid
            .pending_register
            .expect("pendingRegister обязан быть на диске сразу после POST /reg, до PATCH");
        assert_eq!(pr.id, "scan-disk-1");
        assert_eq!(pr.token, "tok-sd-1");

        patch_go_rw.write_all(b"GO\n").unwrap();
        patch_go_rw.flush().unwrap();
        let started = scan_task.await.unwrap().unwrap();
        assert!(started.running);
        st.scanner().shutdown().await;
        assert_eq!(
            st.data().scan_account.as_ref().map(|a| a.id.as_str()),
            Some("scan-disk-1")
        );
        assert!(st.data().pending_register.is_none());
    }
}

// Регрессии п. 8, п. 10, п. 12:
// - `ScanStatus.errorCode` заполняется при ошибке движка;
// - инвалидация `freevpn.state` идёт только на старте, смене стадии и завершении (без спама на `start`/`progress`/`hit`/`done`);
// - в текстах ошибок для человека нет `awgm-warpscout`, `run_id` и `endpoint`.
#[tokio::test]
async fn scanner_error_code_invalidation_budget_and_human_messages() {
    // 1. Инвалидация `freevpn.state`: при 5 `hit` + `progress` + `done` уходят ровно 3 причины.
    let acct = sample_account("inv-1", [100u8; 32]);
    let (_d, fake, st) = make_runtime_state(
        "fv-inv-budget",
        ModuleData {
            account: Some(acct),
            ..ModuleData::default()
        },
        Some(
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":5}\\n'\nfor i in 1 2 3 4 5; do\n  printf '{\"type\":\"progress\",\"done\":%s,\"total\":5}\\n' \"$i\"\n  printf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.%s:2408\",\"handshake_ms\":10,\"ping_ms\":%s,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n' \"$i\" \"$((10+i))\"\ndone\nprintf '{\"type\":\"done\",\"scanned\":5,\"hits\":5,\"elapsed_ms\":40}\\n'\n",
        ),
        Duration::from_millis(150),
    )
    .await;
    fake.rule("GET", "/tunnels", 200, json!([]));
    st.set_viewers(true);

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    fake.on("POST", "/events", move |r| {
        let _ = ev_tx.send(r.body.clone());
    });

    st.scanner()
        .start_scan(
            st.clone(),
            ScanRequest {
                endpoints: (1..=5).map(|i| format!("162.159.192.{i}:2408")).collect(),
                ..ScanRequest::default()
            },
            7,
            13_000,
        )
        .await
        .unwrap();

    let mut invalidations = Vec::new();
    let mut stream_count = 0usize;
    loop {
        let ev = ev_rx.recv().await.unwrap();
        if ev.get("stream").is_some() {
            stream_count += 1;
        }
        if ev["resource"] == "freevpn.state" {
            let reason = ev["reason"].as_str().unwrap().to_owned();
            let done = reason == "scan_finished";
            invalidations.push(reason);
            if done {
                break;
            }
        }
    }
    assert_eq!(
        invalidations,
        vec!["scan_started", "scan_stage", "scan_finished"],
        "не должно быть спама инвалидаций freevpn.state на каждый hit/progress/done"
    );
    assert!(
        stream_count >= 5,
        "при viewers=true поток freevpn.scan обязан публиковаться на находках: {stream_count}"
    );
    let fin = st.scanner().scan_status();
    assert_eq!(fin.stage, ScanStage::Done);
    assert_eq!(fin.hits.len(), 5);
    assert!(fin.awg.is_some());

    // 2. `ScanStatus.errorCode` при ошибке движка.
    let (_d2, fake2, st2) = make_runtime_state(
        "fv-err-code",
        ModuleData {
            account: Some(sample_account("inv-2", [101u8; 32])),
            ..ModuleData::default()
        },
        Some("#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"error\",\"message\":\"socket denied\"}\\n'\nexit 1\n"),
        Duration::from_millis(150),
    )
    .await;
    fake2.rule("GET", "/tunnels", 200, json!([]));
    let (ev_tx2, mut ev_rx2) = mpsc::unbounded_channel();
    fake2.on("POST", "/events", move |r| {
        let _ = ev_tx2.send(r.body.clone());
    });
    st2.scanner()
        .start_scan(
            st2.clone(),
            ScanRequest {
                endpoints: vec!["162.159.192.1:2408".into()],
                ..ScanRequest::default()
            },
            8,
            13_100,
        )
        .await
        .unwrap();
    loop {
        let ev = ev_rx2.recv().await.unwrap();
        if ev.get("resource").is_some() && ev["reason"] == "scan_finished" {
            break;
        }
    }
    let st_err = st2.scanner().scan_status();
    assert_eq!(st_err.stage, ScanStage::Failed);
    assert_eq!(st_err.error_code, "freevpn.upstream_error");
    assert_eq!(st_err.error, "socket denied");

    // 3. Проверка отсутствия технических терминов `awgm-warpscout`, `run_id`, `endpoint` в текстах ошибок.
    let mut human_errors = Vec::new();
    human_errors.push(warp::valid_endpoint("bad").unwrap_err().to_string());
    human_errors.push(warp::valid_ipv4_endpoint("[::1]:2408").unwrap_err().to_string());
    let fj = FindJunkCoordinator::new();
    let mut data_tmp = ModuleData::default();
    human_errors.push(
        fj.apply(
            &FindJunkApplyRequest {
                run_id: 42,
                ..FindJunkApplyRequest::default()
            },
            &mut data_tmp,
        )
        .unwrap_err()
        .to_string(),
    );
    let (_d3, _f3, st3) = make_runtime_state("fv-no-bin", ModuleData::default(), None, Duration::from_millis(50)).await;
    human_errors.push(
        st3.scanner()
            .start_scan(st3.clone(), ScanRequest::default(), 9, 13_150)
            .await
            .unwrap_err()
            .to_string(),
    );
    human_errors.push(
        st3.scanner()
            .start_get_warp(st3.clone(), GetWarpRequest::default(), 9, 13_200)
            .await
            .unwrap_err()
            .to_string(),
    );
    for msg in &human_errors {
        let low = msg.to_ascii_lowercase();
        assert!(
            !low.contains("awgm-warpscout") && !low.contains("run_id") && !low.contains("endpoint"),
            "в тексте для человека не должно быть технических терминов: {msg}"
        );
    }
    st.scanner().shutdown().await;
    st2.scanner().shutdown().await;
    st3.scanner().shutdown().await;
}

// Регрессия F3B и F7:
// - `pendingCreate` на диске сразу после `POST /reg` хранит подобранный неконфликтующий `addressV4` (`172.16.0.3`);
// - отмена `get-warp` во время `PUT /account` при `DELETE 503` (путь `rollback_and_clear_pending_create`)
//   переносит временный токен в `pendingRetire` на диске и очищает `pendingCreate`.
#[tokio::test]
async fn get_warp_cancel_during_license_carry_failed_delete_queues_retire_and_persists_ipv4() {
    let d = TmpDir::new("fv-rollback-put-503");
    std::fs::create_dir(d.join("data")).unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let mut occupied: Value = core_tunnel();
    occupied["id"] = json!("t-occaaa");
    occupied["interface"]["addresses"] = json!(["172.16.0.2/32"]);
    occupied["createdBy"] = json!("freevpn");
    occupied["defaultRoute"] = json!(false);
    fake.rule("GET", "/tunnels", 200, json!([occupied]));

    let put_in = d.join("put-in.fifo");
    let put_go = d.join("put-go.fifo");
    for fifo in [&put_in, &put_go] {
        assert!(Command::new("mkfifo").arg(fifo).status().unwrap().success());
    }
    let put_in_rw = OpenOptions::new().read(true).write(true).open(&put_in).unwrap();
    let mut put_go_rw = OpenOptions::new().read(true).write(true).open(&put_go).unwrap();

    let fake_fetch = d.join("fetch.sh");
    write_exec(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r line\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-put-503\",\"token\":\"tok-put-503\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"PUT\"'*)\n    printf 'IN_PUT\\n' > '{}'\n    read -r _go < '{}'\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":503,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
            put_in.display(),
            put_go.display(),
        ),
    );
    let mod_dir = d.join("mod");
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.6:2408\",\"handshake_ms\":12,\"ping_ms\":20,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":10}\\n'\n",
    );

    let mut primary = sample_account("rb-prim", [102u8; 32]);
    primary.warp_plus = true;
    primary.account_type = "unlimited".to_owned();
    primary.license = "LIC-ROLLBACK-503".to_owned();
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        ..ModuleData::default()
    };
    let data_path = d.join("data/freevpn.json");
    std::fs::write(&data_path, serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    let st = St::with_runtime(
        awgm_store::load::<ModuleData>(data_path.clone(), DATA_SCHEMA_VERSION, |_| {}).unwrap(),
        Core::new(d.join("c.sock"), NAME.parse().unwrap()),
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(Some(fake_fetch), None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(mod_dir, Duration::from_millis(150)),
    );

    st.scanner()
        .start_get_warp(
            st.clone(),
            GetWarpRequest {
                endpoints: vec!["162.159.192.6:2408".into()],
                reuse_account: Some(false),
                ..GetWarpRequest::default()
            },
            11,
            14_000,
        )
        .await
        .unwrap();

    let wait_put = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let _ = BufReader::new(put_in_rw).read_line(&mut line);
        line
    });
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), wait_put)
            .await
            .expect("таймаут ожидания PUT /account")
            .unwrap()
            .trim(),
        "IN_PUT"
    );

    // F3B: pendingCreate на диске уже содержит подобранный свободный addressV4 = 172.16.0.3.
    let mid: ModuleData = serde_json::from_slice(&std::fs::read(&data_path).unwrap()).unwrap();
    let pc = mid.pending_create.expect("pendingCreate обязан быть на диске");
    assert_eq!(pc.account.id, "gw-put-503");
    assert_eq!(
        pc.account.address_v4, "172.16.0.3",
        "pendingCreate обязан сразу фиксировать подобранный свободный IPv4"
    );

    // Отменяем get-warp во время паузы на PUT /account, затем отпускаем PUT -> DELETE 503.
    let stopped = st.scanner().stop_get_warp().await;
    assert_eq!(stopped.stage, GetWarpStage::Cancelled);
    put_go_rw.write_all(b"GO\n").unwrap();
    put_go_rw.flush().unwrap();
    st.scanner().shutdown().await;

    let end: ModuleData = serde_json::from_slice(&std::fs::read(&data_path).unwrap()).unwrap();
    assert!(end.pending_create.is_none());
    assert!(
        end.pending_retire
            .iter()
            .any(|a| a.id == "gw-put-503" && a.token == "tok-put-503"),
        "при отмене в PUT /account и сбое DELETE 503 токен обязан попасть в pendingRetire: {:?}",
        end.pending_retire
    );
}

// Регрессия F5:
// - `stop_scan` во время медленного `snapshot_with_routes` в стадии `preparing` прерывает подготовку
//   немедленно (без ожидания ответа ядра) и переводит статус в `cancelled` с публикацией `scan_finished`;
// - обрыв/отмена задачи `start_scan` (HTTP disconnect) во время `preparing` также публикует `scan_finished`.
#[tokio::test]
async fn scanner_cancel_and_disconnect_during_preparing_stage() {
    let d = TmpDir::new("fv-prep-cancel");
    std::fs::create_dir(d.join("data")).unwrap();
    let (core_srv, mut ev_rx) = PausedCore::start(&d.join("c.sock")).await;
    core_srv.set_tunnels(json!([]));

    let mod_dir = d.join("mod");
    write_exec(
        &mod_dir.join("bin/awgm-warpscout"),
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(sample_account("prep-p1", [103u8; 32])),
        ..ModuleData::default()
    };
    let data_path = d.join("data/freevpn.json");
    std::fs::write(&data_path, serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    let st = St::with_runtime(
        awgm_store::load::<ModuleData>(data_path, DATA_SCHEMA_VERSION, |_| {}).unwrap(),
        Core::new(d.join("c.sock"), NAME.parse().unwrap()),
        Arc::new(AtomicBool::new(true)),
        FetchClient::new(None, None),
        Arc::new(AtomicBool::new(false)),
        ScannerRuntime::with_kill_grace(mod_dir, Duration::from_millis(150)),
    );

    // 1. Отмена через `stop_scan` прямо на паузе `GET /tunnels` (без отпускания `get_go`).
    let (get_in_1, _get_go_1) = core_srv.pause_next_get_tunnels();
    let st1 = st.clone();
    let start_h1 = tokio::spawn(async move {
        st1.scanner()
            .start_scan(
                st1.clone(),
                ScanRequest {
                    endpoints: vec!["162.159.192.6:2408".into()],
                    ..ScanRequest::default()
                },
                12,
                14_100,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), get_in_1)
        .await
        .expect("таймаут входа в GET /tunnels")
        .unwrap();
    assert_eq!(st.scanner().scan_status().stage, ScanStage::Preparing);

    let stopped = tokio::time::timeout(Duration::from_secs(3), st.scanner().stop_scan())
        .await
        .expect("stop_scan обязан немедленно прервать snapshot_with_routes на стадии preparing");
    assert!(!stopped.running);
    assert_eq!(stopped.stage, ScanStage::Cancelled);
    assert!(stopped.aborted);
    let res1 = tokio::time::timeout(Duration::from_secs(3), start_h1)
        .await
        .expect("start_scan обязан завершиться после отмены")
        .unwrap()
        .unwrap();
    assert!(!res1.running);
    assert_eq!(res1.stage, ScanStage::Cancelled);
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(3), ev_rx.recv())
            .await
            .expect("ожидалась публикация scan_finished после отмены preparing")
            .unwrap();
        if ev.get("resource").is_some() && ev["reason"] == "scan_finished" {
            break;
        }
    }

    // 2. Обрыв HTTP-клиента (drop/abort задачи `start_scan`) во время `preparing` обязан
    //    снять статус `preparing` и опубликовать `scan_finished`.
    let (get_in_2, _get_go_2) = core_srv.pause_next_get_tunnels();
    let st2 = st.clone();
    let start_h2 = tokio::spawn(async move {
        let _ = st2
            .scanner()
            .start_scan(
                st2.clone(),
                ScanRequest {
                    endpoints: vec!["162.159.192.6:2408".into()],
                    ..ScanRequest::default()
                },
                13,
                14_200,
            )
            .await;
    });
    tokio::time::timeout(Duration::from_secs(5), get_in_2)
        .await
        .expect("таймаут входа во второй GET /tunnels")
        .unwrap();
    assert_eq!(st.scanner().scan_status().stage, ScanStage::Preparing);
    start_h2.abort();
    let _ = start_h2.await;

    loop {
        let ev = tokio::time::timeout(Duration::from_secs(3), ev_rx.recv())
            .await
            .expect("StartingGuard::drop обязан опубликовать scan_finished при обрыве клиента")
            .unwrap();
        if ev.get("resource").is_some() && ev["reason"] == "scan_finished" {
            break;
        }
    }
    let after_drop = st.scanner().scan_status();
    assert!(!after_drop.running);
    assert_eq!(after_drop.stage, ScanStage::Cancelled);
    assert!(after_drop.aborted);

    st.scanner().shutdown().await;
}

// B53: сервер из `162.159.193.0/24` движку отвечает, а туннелю на свежем ключе — нет, поэтому
// сам модуль её не ищет; названный пользователем адрес оттуда — его выбор. Мутация: вернуть
// подсеть в умолчание → красный.
#[test]
fn scanner_default_prefixes_skip_the_leaky_subnet() {
    assert!(!DEFAULT_PREFIXES.contains(&"162.159.193.0/24"));
    assert!(build_sample_endpoints(1, false, 7).iter().all(|ep| !ep.starts_with("162.159.193.")));
}
