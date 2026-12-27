//! Адаптивный перебор и `find-junk`.

use super::*;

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
    st.set_viewers(true);

    let mut ev_rx = events(&fake);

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
    soon(async {
        loop {
            let ev = ev_rx.recv().await.unwrap();
            if ev.get("stream").is_some() && ev["data"]["stage"] == "masking" {
                saw_masking_stage = true;
            }
            if ev.get("resource").is_some() && ev["reason"] == "scan_finished" {
                break;
            }
        }
    })
    .await;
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
    let mut ev_rx = events(&fake);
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
    soon(async {
        while ev_rx.recv().await.unwrap()["reason"] != "find_junk_finished" {}
    })
    .await;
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

    let mut ev_rx = events(&fake);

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
    soon(async {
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
    })
    .await;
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

// Длинный текст ошибки режется по границе знака, и событие влезает в потолок; у скана маскировка при
// этом остаётся: ошибка режется раньше неё.
#[test]
fn scanner_stream_events_cut_long_error_on_char_boundary() {
    // Байт 256 приходится на середину двухбайтового знака.
    let long = format!("x{}", "я".repeat(20_000));
    let cut = format!("x{}", "я".repeat(127));
    let awg = AwgParams { signature_profile: "custom".to_owned(), ..AwgParams::default() };
    let events = [
        (
            "scan",
            bounded_scan_stream_event(&ScanStatus { error: long.clone(), awg: Some(awg), ..ScanStatus::default() }),
        ),
        (
            "find_junk",
            bounded_find_junk_stream_event(&FindJunkStatus { error: long, ..FindJunkStatus::default() }),
        ),
    ];
    for (name, event) in events {
        let event = event.unwrap_or_else(|| panic!("{name}: событие должно уложиться в 16 КиБ"));
        assert!(serde_json::to_vec(&event).unwrap().len() <= MAX_EVENT_BODY_BYTES, "{name}");
        let data = &serde_json::to_value(&event).unwrap()["data"];
        assert_eq!(data["error"], cut.as_str(), "{name}");
        assert_eq!(data["truncated"], true, "{name}");
        assert_eq!(data.get("awg").is_some(), name == "scan", "{name}");
    }
}
