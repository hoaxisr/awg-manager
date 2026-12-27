//! Настенные часы: timerfd и уход часов вперёд.

use super::*;

// П. 2: `timerfd` по `CLOCK_REALTIME` с `TFD_TIMER_ABSTIME` — прошедший дедлайн срабатывает
// сразу, ближайший — по стенным часам, далёкий не срабатывает раньше и чисто снимается при отмене.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn proton_item2_realtime_timerfd_deadline() {
    use std::time::{SystemTime, UNIX_EPOCH};

    use awgm_mod_freevpn::proton_http::wait_realtime_timespec;

    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now_sec = now.as_secs() as i64;

    // 1. Прошедшая метка срабатывает немедленно.
    tokio::time::timeout(Duration::from_secs(2), wait_realtime_timespec(now_sec - 1, 0))
        .await
        .expect("прошедший timerfd должен сработать сразу")
        .unwrap();

    // 2. Ближайшая абсолютная метка (+40 мс) срабатывает вовремя.
    let near = now + Duration::from_millis(40);
    tokio::time::timeout(
        Duration::from_secs(2),
        wait_realtime_timespec(near.as_secs() as i64, near.subsec_nanos() as i64),
    )
    .await
    .expect("ближайший timerfd должен сработать")
    .unwrap();

    // 3. Далёкая метка (+3600 с) не срабатывает преждевременно и освобождает fd при отмене.
    let fired = tokio::select! {
        _ = wait_realtime_timespec(now_sec + 3600, 0) => true,
        _ = tokio::time::sleep(Duration::from_millis(20)) => false,
    };
    assert!(!fired, "далёкий timerfd не должен срабатывать раньше срока");
}

/// Тесты `8032794573` (Тесты #3 и #4) и `audit2.md` (P2 #3 и #4):
/// 1) `proton_worker` с настоящими системными часами (без `H::with_clock`) проходит проход 1
///    вхолостую (0 вызовов `/certificate`), взводит реальный `timerfd` и просыпается по сроку;
/// 2) `watch_clock_set_target` возвращает `None` при RTC >= `KTIME_SAFE_MAX_SECS - 60` (без spin);
/// 3) `Code: 401` при HTTP 200 не запускает `/auth/v4/refresh`;
/// 4) один и тот же адрес сервера в двух записях `logicals` (`Status: 0` и `Status: 1`) в обоих
///    порядках не считается снятым и попадает в список серверов.
#[tokio::test]
async fn proton_review_8032794573_real_clock_timerfd_and_parser_edges() {
    // 1. Настоящие системные часы (`H::new`, `custom_clock = false`): сперва ставим `FetchServer`,
    //    затем фиксируем `now_real + 2`, убеждаемся что проход 1 завершился с 0 вызовов (взвёл
    //    реальный `timerfd`), и только затем `timerfd` будит автопродление.
    {
        let mut h = H::new("fv-p-real-tfd").await;
        let cert_calls = Arc::new(AtomicUsize::new(0));
        let cert_in = cert_calls.clone();
        let new_exp_box = Arc::new(Mutex::new(0i64));
        let new_exp_in = new_exp_box.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_in.fetch_add(1, Ordering::SeqCst);
                let exp = *new_exp_in.lock().unwrap();
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": exp, "RefreshTime": exp - 86_400})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let now_real = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let new_exp = now_real + 604_800;
        *new_exp_box.lock().unwrap() = new_exp;
        let acct = sample_free_proton(134, now_real + 3600, now_real + 2, now_real);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let p1 = h.wait_worker_pass(1).await;
        assert_eq!(
            cert_calls.load(Ordering::SeqCst),
            0,
            "проход 1 обязан завершиться вхолостую и взвести timerfd до дедлайна"
        );
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_pass(p1 + 1).await;
        assert_eq!(cert_calls.load(Ordering::SeqCst), 1);
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["certExpiresUnix"], new_exp);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 1b (Аудит2 P2 #3): защита от 100% CPU busy-spin при сбитом RTC >= 2100-01-01.
    #[cfg(target_os = "linux")]
    {
        use awgm_mod_freevpn::proton_http::watch_clock_set_target;

        let normal = watch_clock_set_target(1_700_000_000).expect("normal target");
        assert!(normal > 1_700_000_000);
        assert!(watch_clock_set_target(4_102_444_800).is_none());
        assert!(watch_clock_set_target(i64::MAX).is_none());
    }

    // 2. `HTTP 200` с `Code: 401` НЕ запускает `/auth/v4/refresh` (только HTTP 401 обновляет токен).
    {
        let mut h = H::with_clock("fv-p-code401-200", 1_700_000_000).await;
        let acct = sample_free_proton(135, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 401, "Error": "code 401 with http 200"}).to_string())
            } else {
                panic!("при HTTP 200 + Code 401 не должен вызываться {url}");
            }
        });
        let m = h.started().await;
        let (st, v) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st, 502, "HTTP 200 + Code 401 обязан вернуть ошибку: {v}");
        assert_eq!(fs.calls().len(), 1);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. Один IP-адрес в двух записях `logicals` (`Status: 0` и `Status: 1`) в обоих порядках:
    //    адрес не попадает в `down_endpoints` и включается в рабочий список серверов.
    {
        let k_live = b64_key(136);
        let watched = BTreeSet::from(["203.0.113.55:51820".to_owned()]);
        for rows in [
            [
                ("NL-FREE#DOWN", "NL", "Amsterdam", 10, 0, 0, "203.0.113.55", k_live.as_str(), 0),
                ("NL-FREE#UP", "NL", "Amsterdam", 15, 0, 1, "203.0.113.55", k_live.as_str(), 1),
            ],
            [
                ("NL-FREE#UP", "NL", "Amsterdam", 15, 0, 1, "203.0.113.55", k_live.as_str(), 1),
                ("NL-FREE#DOWN", "NL", "Amsterdam", 10, 0, 0, "203.0.113.55", k_live.as_str(), 0),
            ],
        ] {
            let body = sample_logicals_json(&rows);
            let parsed = stream_parse_free_servers(200, &body, &watched).unwrap();
            assert!(
                !parsed.down_endpoints.contains("203.0.113.55:51820"),
                "адрес с хотя бы одной рабочей записью не должен считаться снятым: {parsed:?}"
            );
            assert_eq!(parsed.servers.len(), 1);
            assert_eq!(parsed.servers[0].endpoint, "203.0.113.55:51820");
            assert_eq!(parsed.servers[0].name, "NL-FREE#UP");
        }
    }
}

/// Регрессии по `issuecomment-8066167843`:
/// 1) `proton_create` сохраняет отпечаток собранной модулем маскировки (`d.set_mask`), поэтому в
///    `GET /targets` у туннеля ProtonVPN `generated: true`, а при `signatureProfile: "custom"` —
///    `generated: false`;
/// 2) спешащие часы не съедают попытку продления: срок 1700500000, часы 1700550000 → отказ →
///    часы исправлены на 1700400000 → наступает срок 1700500010 → продление выполняется; при этом
///    при отказе сертификата отдаётся `freevpn.proton_renew_failed` и фраза «Продление ключа не
///    удалось» (в отличие от `freevpn.proton_servers_refresh_failed`);
/// 3) `arm_realtime_timerfd` ставит `CLOCK_REALTIME` и `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`
///    (проверяется по `/proc/self/fdinfo/<fd>`: `clockid: 0`, `settime flags: 03`).
#[tokio::test]
async fn proton_review_8066167843_mask_clock_ahead_fdinfo_and_error_codes() {
    // 1. Отпечаток маскировки при создании туннеля ProtonVPN: `generated: true` для собранной
    //    модулем маскировки и `generated: false` для пользовательской (`custom`).
    for (case_name, tunnel_id, custom_awg, want_generated) in [
        ("generated", "t-p4mska", None, true),
        (
            "custom",
            "t-p4mskb",
            Some(json!({
                "signatureProfile": "custom",
                "jc": 4,
                "jmin": 10,
                "jmax": 20,
                "i1": "<b 0102>"
            })),
            false,
        ),
    ] {
        let h = H::with_clock(&format!("fv-p-mask-{case_name}"), 1_700_000_000).await;
        let acct = sample_free_proton(142, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let pub_k = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule("POST", "/tunnels", 201, json!({"id": tunnel_id}));

        let fake = h.fake.clone();
        let pub_in = pub_k.clone();
        h.fake.on("POST", "/tunnels", move |rec| {
            let mut tun = proton_tunnel_json(
                tunnel_id,
                "ProtonMask",
                &pub_in,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000,
            );
            tun["interface"]["awg"] = rec.body["interface"]["awg"].clone();
            fake.rule("GET", "/tunnels", 200, json!([tun]));
        });

        let m = h.started().await;
        let mut req_body = json!({
            "provider": "proton",
            "action": "create",
            "mode": "kernel",
            "endpoint": "203.0.113.10:51820",
            "name": "ProtonMask"
        });
        if let Some(awg) = custom_awg {
            req_body["awg"] = awg;
        }
        let (s_cr, v_cr) = h.post("/api/m/freevpn/apply", &req_body).await;
        assert_eq!(s_cr, 200, "{case_name}: {v_cr}");

        let (s_tgt, v_tgt) = h.get("/api/m/freevpn/targets").await;
        assert_eq!(s_tgt, 200, "{case_name}: {v_tgt}");
        let src = v_tgt["obfuscationSources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == tunnel_id)
            .unwrap_or_else(|| panic!("{case_name}: нет туннеля {tunnel_id} в {v_tgt}"));
        assert_eq!(
            src["generated"],
            json!(want_generated),
            "{case_name}: {src}"
        );
        let disk = proton_disk_json(&h);
        if want_generated {
            assert!(
                !disk["masks"][tunnel_id].as_str().unwrap_or("").is_empty(),
                "{case_name}: отпечаток маскировки обязан быть на диске: {disk}"
            );
        } else {
            assert!(
                disk.get("masks").is_none(),
                "{case_name}: для custom маскировки отпечатка быть не должно: {disk}"
            );
        }
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. Спешащие часы не съедают попытку продления:
    //    cert_refresh_unix = 1700500000, часы 1700550000 -> отказ -> 1700400000 -> 1700500010.
    {
        let mut h = H::with_clock("fv-p-clock-ahead-reset", 1_700_550_000).await;
        let acct = sample_free_proton(143, 1_700_586_400, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let cert_in = cert_calls.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                let n = cert_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (503, json!({"Code": 503, "Error": "temporarily offline"}).to_string())
                } else {
                    (
                        200,
                        json!({
                            "Code": 1000,
                            "ExpirationTime": 1_701_200_000i64,
                            "RefreshTime": 1_701_100_000i64
                        })
                        .to_string(),
                    )
                }
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[(
                        "NL-FREE#1",
                        "NL",
                        "Amsterdam",
                        10,
                        0,
                        1,
                        "203.0.113.10",
                        &k1,
                        1,
                    )]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        assert_eq!(cert_calls.load(Ordering::SeqCst), 1);

        let (_, st_fail) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_fail["protonErrorCode"], PROTON_ERR_RENEW_FAILED, "{st_fail}");
        assert!(
            st_fail["protonError"]
                .as_str()
                .unwrap_or("")
                .contains("Продление ключа не удалось"),
            "{st_fail}"
        );

        // Часы поправились (до срока продления): отметка «уже пробовал» обязана сняться.
        h.set_clock(1_700_400_000);
        let _ = h.nudge_proton_worker().await;
        assert_eq!(cert_calls.load(Ordering::SeqCst), 1);

        // Наступил настоящий срок без нового внешнего события: продление обязано сработать.
        h.set_clock(1_700_500_010);
        let _ = h.nudge_proton_worker().await;
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_idle().await;
        assert_eq!(
            cert_calls.load(Ordering::SeqCst),
            2,
            "после исправления спешащих часов продление на настоящем сроке обязано выполниться"
        );
        let (_, st_ok) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_ok["proton"]["certExpiresUnix"], 1_701_200_000i64);
        assert!(st_ok.get("protonError").is_none(), "{st_ok}");
        assert!(st_ok.get("protonErrorCode").is_none(), "{st_ok}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. Проверка флага `TFD_TIMER_CANCEL_ON_SET` по `/proc/self/fdinfo/<fd>`:
    //    `clockid: 0` (`CLOCK_REALTIME`), `settime flags: 03` (`ABSTIME | CANCEL_ON_SET`).
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;

        use awgm_mod_freevpn::proton_http::{arm_realtime_timerfd, watch_clock_set_target};

        let now_real = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        for target_sec in [
            now_real + 3600,
            watch_clock_set_target(now_real).expect("watch_clock_set_target"),
        ] {
            let owned = arm_realtime_timerfd(target_sec, 0).expect("arm_realtime_timerfd");
            let fdinfo = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", owned.as_raw_fd()))
                .expect("read /proc/self/fdinfo/<fd>");
            let clockid = fdinfo
                .lines()
                .find_map(|l| l.strip_prefix("clockid:"))
                .map(str::trim)
                .unwrap_or_else(|| panic!("нет clockid в fdinfo:\n{fdinfo}"));
            assert_eq!(clockid, "0", "ожидается CLOCK_REALTIME (0):\n{fdinfo}");
            let raw_flags = fdinfo
                .lines()
                .find_map(|l| l.strip_prefix("settime flags:"))
                .map(str::trim)
                .unwrap_or_else(|| panic!("нет settime flags в fdinfo:\n{fdinfo}"));
            let flags = u32::from_str_radix(raw_flags, 8)
                .unwrap_or_else(|e| panic!("неверный octal settime flags {raw_flags:?}: {e}"));
            assert_eq!(
                flags, 0o3,
                "ожидается settime flags: 03 (TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET), получено {raw_flags:?}:\n{fdinfo}"
            );
        }
    }
}
