//! Параметры, снятие процесса, маршрут и учётная запись прогона.

use super::*;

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
    executable(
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
    executable(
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
// и сохраняет найденные узлы; в scanner_exec нет process_group(0) и учёта осиротевших.
#[tokio::test]
async fn scanner_b23_b25_item10_cancel_sigterm_sigkill_and_no_process_group() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("scanner_exec"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.push(dir.join("scanner_exec.rs"));
    let src: String = files
        .iter()
        .map(|f| std::fs::read_to_string(f).unwrap() + "\n")
        .collect();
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

    let mut ev_rx = events(&fake);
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
