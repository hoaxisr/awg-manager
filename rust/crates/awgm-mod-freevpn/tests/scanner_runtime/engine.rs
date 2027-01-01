//! Границы и отказы движка.

use super::*;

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
    executable(
        &bin,
        &format!(
            "#!/bin/sh\ncat >/dev/null\nprintf '{{\"type\":\"error\",\"message\":\"leak %s and %s\"}}\\n' '{}' 'TOP-SECRET-PSK-VAL'\nexit 1\n",
            acct.private_key,
        ),
    );
    let (_tx, mut rx) = watch::channel(false);
    let (mut coord, run_id) = running_scan(&acct.public_key);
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
    st.set_viewers(true);

    let mut ev_rx = events(&fake);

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
    soon(async {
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
    })
    .await;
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
    let mut ev_rx2 = events(&fake2);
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
    soon(async {
        loop {
            let ev = ev_rx2.recv().await.unwrap();
            if ev.get("resource").is_some() && ev["reason"] == "scan_finished" {
                break;
            }
        }
    })
    .await;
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

// B53: сервер из `162.159.193.0/24` движку отвечает, а туннелю на свежем ключе — нет, поэтому
// сам модуль её не ищет; названный пользователем адрес оттуда — его выбор. Мутация: вернуть
// подсеть в умолчание → красный.
#[test]
fn scanner_default_prefixes_skip_the_leaky_subnet() {
    assert!(!DEFAULT_PREFIXES.contains(&"162.159.193.0/24"));
    assert!(build_sample_endpoints(1, false, 7).iter().all(|ep| !ep.starts_with("162.159.193.")));
}

// Отказ прогона: код движка, а без него — `upstream`; текст — без пробелов по краям.
#[test]
fn scanner_failed_run_reports_code_and_text() {
    let junk = normalize_find_junk_request(FindJunkRequest::default()).unwrap();
    for (code, want) in [(Some("freevpn.scanner_timeout"), "freevpn.scanner_timeout"), (None, "freevpn.upstream_error")] {
        let (mut scan, scan_id) = running_scan("key");
        assert!(scan.finish(scan_id, code, Some("  движок упал\n".to_owned()), false, 7));
        let mut fj = FindJunkCoordinator::new();
        let fj_id = fj.begin_preparing(&junk, 1);
        assert!(fj.activate_prepared(fj_id, String::new(), 0));
        assert!(fj.finish(fj_id, code, Some("  движок упал\n".to_owned()), false, 7));

        for (name, stage, error_code, error) in [
            ("scan", scan.status().stage, &scan.status().error_code, &scan.status().error),
            ("find_junk", fj.status().stage, &fj.status().error_code, &fj.status().error),
        ] {
            assert_eq!(stage, ScanStage::Failed, "{name}");
            assert_eq!((error_code.as_str(), error.as_str()), (want, "движок упал"), "{name}");
        }
    }
}
