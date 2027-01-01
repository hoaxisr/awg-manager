//! Остановка прогонов и стадии «Получить WARP».

use super::*;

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
    assert!(fj.activate_prepared(fj1, "ppp0".to_owned(), 0));
    fj.finish(fj1, None, None, false, 101);
    let fj2 = fj.begin_preparing(&norm_fj, 102);
    assert!(fj.activate_prepared(fj2, "ppp0".to_owned(), 0));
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
    save(&d, &init_data);
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let own_tun = own_tunnel("t-ownaaa", &primary_pub);
    fake.rule("GET", "/tunnels", 200, json!([own_tun]));

    let (entered_fifo, entered_rw) = d.pipe("entered.fifo");
    let (release_fifo, mut release_rw) = d.pipe("release.fifo");

    let fake_fetch = d.join("fake-fetch.sh");
    executable(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r _line\nprintf 'IN\\n' > '{}'\nread -r _go < '{}'\nprintf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-reg-1\",\"token\":\"tok-reg-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n",
            entered_fifo.display(),
            release_fifo.display(),
            WARP_PEER_PUBLIC_KEY,
        ),
    );
    let spawned_marker = d.join("warpscout-spawned");
    engine(
        &d,
        &format!(
            "#!/bin/sh\ncat >/dev/null\ntouch '{}'\nprintf '{{\"type\":\"done\",\"scanned\":0,\"hits\":0}}\\n'\n",
            spawned_marker.display(),
        ),
    );

    let st = state_in(&d, Some(fake_fetch), KILL_GRACE);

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
    assert_eq!(pipe_line(entered_rw).await, "IN");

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
    executable(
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
    let (d, fake) = empty_core("fv-gw-cancel").await;
    fake.rule("POST", "/tunnels", 201, json!({"id": "t-never2"}));

    let (entered_fifo, entered_rw) = d.pipe("gw-c-in.fifo");
    let (release_fifo, mut release_rw) = d.pipe("gw-c-go.fifo");

    let fake_fetch = d.join("fake-fetch.sh");
    executable(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r _line\nprintf 'IN\\n' > '{}'\nread -r _go < '{}'\nprintf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-persisted-1\",\"token\":\"tok-persisted-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n",
            entered_fifo.display(),
            release_fifo.display(),
            WARP_PEER_PUBLIC_KEY,
        ),
    );
    let spawned_marker = d.join("warpscout-spawned");
    engine(
        &d,
        &format!(
            "#!/bin/sh\ncat >/dev/null\ntouch '{}'\nprintf '{{\"type\":\"start\",\"total\":5}}\\n'\nexec sleep 30\n",
            spawned_marker.display(),
        ),
    );

    let st = state_in(&d, Some(fake_fetch), KILL_GRACE);

    let mut ev_rx = events(&fake);

    // 1. Запускаем «Получить WARP» без аккаунта, ждём входа в awgm-fetch, отменяем операцию.
    let started = st
        .scanner()
        .start_get_warp(st.clone(), GetWarpRequest::default(), 11, 6000)
        .await
        .unwrap();
    assert!(started.running);
    assert_eq!(started.stage, GetWarpStage::Account);

    assert_eq!(pipe_line(entered_rw).await, "IN");

    let cancelled = st.scanner().stop_get_warp().await;
    assert!(!cancelled.running);
    assert_eq!(cancelled.stage, GetWarpStage::Cancelled);
    assert!(cancelled.aborted);
    assert!(!spawned_marker.exists(), "движок не должен запускаться после отмены");

    // Отпускаем ответ Cloudflare: фоновая задача обязана дописать регистрацию на диск.
    release_rw.write_all(b"GO\n").unwrap();
    release_rw.flush().unwrap();
    soon(async {
        loop {
            let ev = ev_rx.recv().await.expect("событие сохранения аккаунта");
            if ev["reason"] == "account_registered" {
                break;
            }
        }
    })
    .await;
    assert_eq!(
        st.data().account.as_ref().map(|a| a.id.as_str()),
        Some("gw-persisted-1"),
        "успешная регистрация Cloudflare должна сохраниться на диск несмотря на отмену"
    );
    assert!(st.data().pending_register.is_none());

    // 2. Повторный запуск уже с аккаунтом доходит до сканера; отмена убивает процесс и не создаёт туннель.
    let (scout_in_fifo, scout_in_rw) = d.pipe("gw-sc-in.fifo");
    engine(
        &d,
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

    assert_eq!(pipe_line(scout_in_rw).await, "SCOUT");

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
pub(super) async fn wait_get_warp_finished(rx: &mut mpsc::UnboundedReceiver<Value>) {
    soon(async {
        loop {
            let ev = rx.recv().await.expect("событие get_warp_finished");
            if ev["reason"] == "get_warp_finished" && ev["resource"] == "freevpn.state" {
                break;
            }
        }
    })
    .await;
}

#[tokio::test]
async fn get_warp_failed_stages_cleanup_exclusivity_and_privacy() {
    let (d, fake) = empty_core("fv-gw-fail").await;

    let fetch_log = d.join("fetch.jsonl");
    let fake_fetch = d.join("fake-fetch.sh");
    // 1. Отказ на этапе account (HTTP 500 от Cloudflare).
    executable(
        &fake_fetch,
        "#!/bin/sh\nread -r _line\nprintf '{\"status\":500,\"headers\":{}}\\n{\"errors\":[{\"message\":\"cf down\"}]}\\n'\n",
    );
    engine(
        &d,
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":0}\\n'\n",
    );

    let st = state_in(&d, Some(fake_fetch.clone()), KILL_GRACE);

    let mut ev_rx = events(&fake);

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

    start_get_warp(&st, "162.159.192.5:2408", None, 22, 7100).await;
    wait_get_warp_finished(&mut ev_rx).await;
    let s2 = st.scanner().get_warp_status();
    assert_eq!(s2.stage, GetWarpStage::Failed);
    assert_eq!(s2.failed_stage, Some(GetWarpStage::Masking));
    assert_eq!(s2.error_code, "freevpn.no_working_attempt");
    assert!(st.data().account.is_some());

    // 3. Приватность: ошибка движка, содержащая private_key, вычищается до записи в GetWarpStatus.
    engine(
        &d,
        &format!(
            "#!/bin/sh\ncat >/dev/null\nprintf '{{\"type\":\"error\",\"message\":\"leak {primary_priv} {primary_tok}\"}}\\n'\nexit 1\n",
        ),
    );
    start_get_warp(&st, "162.159.192.5:2408", None, 23, 7200).await;
    wait_get_warp_finished(&mut ev_rx).await;
    let s3 = st.scanner().get_warp_status();
    assert_eq!(s3.stage, GetWarpStage::Failed);
    assert_eq!(s3.failed_stage, Some(GetWarpStage::Search));
    assert!(!s3.error.contains(&primary_priv), "private_key утёк: {}", s3.error);
    assert!(!s3.error.contains(&primary_tok), "token утёк: {}", s3.error);
    assert!(s3.error.contains("<redacted>"), "ожидалась замена секрета: {}", s3.error);

    // 4. Отказ POST /tunnels (400) при reuse_account=false: временный аккаунт отзывается (DELETE),
    //    pending_create и pending_retire очищаются.
    executable(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-temp-drop\",\"token\":\"tok-temp-drop\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":204,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
            fetch_log.display(),
        ),
    );
    engine(&d, &one_hit("162.159.192.6:2408", 12, 20));
    fake.rule(
        "POST",
        "/tunnels",
        400,
        json!({"code": "invalid_body", "message": "bad tunnel"}),
    );

    start_get_warp(&st, "162.159.192.6:2408", Some(false), 24, 7300).await;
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
    //    find_created_tunnel находит его по createdBy="freevpn" и ключу и завершает операцию успехом.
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
    fake.on("POST", "/tunnels", move |r| {
        if !called_post.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let mut tun = created_in_core.clone();
            let key = r.body["interface"]["privateKey"].as_str().unwrap();
            tun["publicKey"] = json!(awgm_mod_freevpn::warp::public_key_of(key).unwrap());
            fake_c.rule("GET", "/tunnels", 200, json!([tun]));
        }
    });
    fake.rule(
        "POST",
        "/tunnels",
        502,
        json!({"code": "unavailable", "message": "timeout"}),
    );

    start_get_warp(&st, "162.159.192.6:2408", Some(true), 25, 7400).await;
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
    let (busy_fifo, busy_rw) = d.pipe("gw-busy.fifo");
    engine(
        &d,
        &format!(
            "#!/bin/sh\ncat >/dev/null\nprintf 'BUSY\\n' > '{}'\nprintf '{{\"type\":\"start\",\"total\":5}}\\n'\nexec sleep 30\n",
            busy_fifo.display(),
        ),
    );
    start_get_warp(&st, "162.159.192.6:2408", None, 26, 7500).await;
    assert_eq!(pipe_line(busy_rw).await, "BUSY");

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
