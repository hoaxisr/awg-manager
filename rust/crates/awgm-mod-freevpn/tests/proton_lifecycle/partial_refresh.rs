//! Частичное обновление по действию пользователя.

use super::*;

/// Регрессия P2 (частичный успех ручного `POST /api/m/freevpn/proton/refresh`):
/// 1) при висящем `needKey` (`freevpn.proton_need_key`) ручной `POST /proton/refresh` обновляет
///    сертификат, очищает `needKey` на диске, а при отказе `/vpn/v1/logicals`:
///    - публикует инвалидацию `freevpn.state` (`proton_refreshed`);
///    - заменяет устаревший `proton_need_key` на `freevpn.proton_servers_refresh_failed` и фразу
///      «Ключ продлён, список серверов обновить не удалось»;
///    - не уходит в немедленный автоповтор без новой причины;
///    - по следующей целевой причине (WAN) догружает только `/logicals` (без повторного
///      `/certificate`) и снимает `protonError`/`protonErrorCode`;
/// 2) то же при предшествующем в памяти `freevpn.proton_renew_failed` после сбоя автопродления.
#[tokio::test]
async fn proton_manual_partial_refresh_updates_state_code_invalidation_and_auto_recovery() {
    // 1. Исходное состояние: сохранённый `needKey` (`freevpn.proton_need_key`).
    {
        let mut h = H::with_clock("fv-p-man-part-needkey", 1_700_600_100).await;
        let mut acct = sample_free_proton(144, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        acct.need_key = "ключ больше не действует — нажмите «Сменить ключ»".to_owned();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let log_calls = Arc::new(AtomicUsize::new(0));
        let cert_in = cert_calls.clone();
        let log_in = log_calls.clone();
        let k9 = b64_key(9);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_in.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    json!({
                        "Code": 1000,
                        "ExpirationTime": 1_701_200_000i64,
                        "RefreshTime": 1_701_100_000i64
                    })
                    .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                let n = log_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (503, json!({"Code": 503, "Error": "logicals down"}).to_string())
                } else {
                    (
                        200,
                        sample_logicals_json(&[(
                            "CH-FREE#9",
                            "CH",
                            "Zurich",
                            5,
                            0,
                            1,
                            "203.0.113.99",
                            &k9,
                            1,
                        )]),
                    )
                }
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let p1 = h.wait_worker_pass(1).await;
        let (_, st0) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st0["protonErrorCode"], PROTON_ERR_NEED_KEY, "{st0}");
        assert_eq!(st0["proton"]["needKey"], "ключ больше не действует — нажмите «Сменить ключ»");
        assert_eq!((cert_calls.load(Ordering::SeqCst), log_calls.load(Ordering::SeqCst)), (0, 0));

        // Ручной refresh: сертификат обновляется, /logicals падает с 503.
        let (s_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(s_ref, 502, "{v_ref}");
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_pass(p1 + 1).await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(
            (cert_calls.load(Ordering::SeqCst), log_calls.load(Ordering::SeqCst)),
            (1, 1),
            "без новой внешней причины немедленного автоповтора /logicals быть не должно"
        );

        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_mid["proton"]["certExpiresUnix"], 1_701_200_000i64);
        assert_eq!(st_mid["proton"]["certRefreshUnix"], 1_701_100_000i64);
        assert!(st_mid["proton"].get("needKey").is_none(), "{st_mid}");
        assert_eq!(
            st_mid["protonErrorCode"],
            PROTON_ERR_SERVERS_REFRESH_FAILED,
            "устаревший proton_need_key обязан смениться на proton_servers_refresh_failed: {st_mid}"
        );
        assert!(
            st_mid["protonError"]
                .as_str()
                .unwrap_or("")
                .contains("Ключ продлён, список серверов обновить не удалось"),
            "{st_mid}"
        );

        // По следующей целевой причине WAN воркер догружает только /logicals и снимает ошибку.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_idle().await;
        assert_eq!(
            (cert_calls.load(Ordering::SeqCst), log_calls.load(Ordering::SeqCst)),
            (1, 2),
            "автодогрузка обязана вызвать только /logicals без повторного /certificate"
        );
        let (_, st_ok) = h.get("/api/m/freevpn/state").await;
        assert!(st_ok.get("protonError").is_none(), "{st_ok}");
        assert!(st_ok.get("protonErrorCode").is_none(), "{st_ok}");
        assert_eq!(st_ok["proton"]["servers"][0]["endpoint"], "203.0.113.99:51820");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. Исходное состояние: `freevpn.proton_renew_failed` в памяти после сбоя автопродления.
    {
        let mut h = H::with_clock("fv-p-man-part-renfail", 1_700_600_100).await;
        let acct = sample_free_proton(145, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let log_calls = Arc::new(AtomicUsize::new(0));
        let cert_in = cert_calls.clone();
        let log_in = log_calls.clone();
        let k9 = b64_key(9);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                let n = cert_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (503, json!({"Code": 503, "Error": "cert offline"}).to_string())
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
                let n = log_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (503, json!({"Code": 503, "Error": "logicals offline"}).to_string())
                } else {
                    (
                        200,
                        sample_logicals_json(&[(
                            "CH-FREE#9",
                            "CH",
                            "Zurich",
                            5,
                            0,
                            1,
                            "203.0.113.99",
                            &k9,
                            1,
                        )]),
                    )
                }
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let p1 = h.wait_worker_pass(1).await;
        let (_, st_fail) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_fail["protonErrorCode"], PROTON_ERR_RENEW_FAILED, "{st_fail}");

        // Ручной refresh: сертификат продлён, /logicals падает -> ошибка и код обновляются + инвалидация.
        let (s_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(s_ref, 502, "{v_ref}");
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_pass(p1 + 1).await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!((cert_calls.load(Ordering::SeqCst), log_calls.load(Ordering::SeqCst)), (2, 1));

        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_mid["proton"]["certExpiresUnix"], 1_701_200_000i64);
        assert_eq!(
            st_mid["protonErrorCode"],
            PROTON_ERR_SERVERS_REFRESH_FAILED,
            "{st_mid}"
        );
        assert!(
            st_mid["protonError"]
                .as_str()
                .unwrap_or("")
                .contains("Ключ продлён, список серверов обновить не удалось"),
            "{st_mid}"
        );

        // Целевое событие WAN догружает только /logicals и очищает состояние ошибки.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_idle().await;
        assert_eq!((cert_calls.load(Ordering::SeqCst), log_calls.load(Ordering::SeqCst)), (2, 2));
        let (_, st_ok) = h.get("/api/m/freevpn/state").await;
        assert!(st_ok.get("protonError").is_none(), "{st_ok}");
        assert!(st_ok.get("protonErrorCode").is_none(), "{st_ok}");
        assert_eq!(st_ok["proton"]["servers"][0]["endpoint"], "203.0.113.99:51820");
        assert_eq!(m.stop().await, exit::OK);
    }
}
