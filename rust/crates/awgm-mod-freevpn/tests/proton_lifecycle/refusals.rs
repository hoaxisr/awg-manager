//! Отказы API Proton: коды и тексты (B84).

use awgm_devkit::fetch::FakeReply;
use awgm_proto::fetch::{CERT_WRONG_HOST, TLS_BROKEN, exit as fetch_exit};

use super::*;

// B84: отказ называет Proton, а подмену DNS — отдельным кодом с советом. Мутации: вернуть общие коды;
// не искать `TLS_BROKEN` или `CERT_WRONG_HOST`; через туннель советовать то же → красный.
#[tokio::test]
async fn proton_refusals_name_proton() {
    let refused = FakeReply::refused;
    for (case, reply, status, code) in [
        ("cert", refused(fetch_exit::TLS, CERT_WRONG_HOST), 502, "freevpn.proton_spoofed"),
        ("tls", refused(fetch_exit::DOWNLOAD, TLS_BROKEN), 502, "freevpn.proton_spoofed"),
        ("net", refused(fetch_exit::DOWNLOAD, "сервер не ответил"), 502, "freevpn.proton_upstream_error"),
        ("busy", FakeReply::ok(429, r#"{"Code":85131,"Error":"slow"}"#), 429, "freevpn.proton_rate_limited"),
        ("down", FakeReply::ok(503, r#"{"Code":503,"Error":"later"}"#), 502, "freevpn.proton_upstream_error"),
    ] {
        let mut h = H::with_clock(&format!("fv-p-refusal-{case}"), 1_700_000_000).await;
        let _fs = FetchServer::install_replies(&mut h, move |_| reply.clone());
        let m = h.started().await;
        let (s, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!((s, v["code"].as_str()), (status, Some(code)), "{case}: {v}");
        let text = v["message"].as_str().unwrap();
        assert!(text.contains("Proton") && !text.contains("Cloudflare"), "{case}: {text}");
        let spoofed = code == "freevpn.proton_spoofed";
        assert_eq!(text.contains("войдите через туннель"), spoofed, "{case}: {text}");
        let route = json!({"ifname": "nwg3", "dns": ["1.1.1.1"]});
        let (s, v) = h.post("/api/m/freevpn/proton/connect", &route).await;
        assert_eq!((s, v["code"].as_str()), (status, Some(code)), "{case}: {v}");
        let text = v["message"].as_str().unwrap();
        assert!(!text.contains("войдите через туннель"), "{case}: {text}");
        assert_eq!(text.contains("и через выбранный туннель, выберите другой"), spoofed, "{case}: {text}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B76: отказ продления называет и причину — кодом, какой ответила бы ручка: по нему страница советует.
// Мутации: не отдавать причину в `/state`; у списка, продления или мёртвого ключа её терять; не снимать с
// самой ошибкой → красный.
#[tokio::test]
async fn failed_renewal_tells_its_cause() {
    for (case, code, cause) in [
        ("renew", PROTON_ERR_RENEW_FAILED, "freevpn.proton_spoofed"),
        ("servers", PROTON_ERR_SERVERS_REFRESH_FAILED, "freevpn.proton_rate_limited"),
        ("dead", PROTON_ERR_NEED_KEY, "freevpn.proton_spoofed"),
    ] {
        let mut h = H::with_clock(&format!("fv-p-cause-{case}"), 1_700_600_100).await;
        seed_proton(&h, sample_free_proton(61, 1_700_600_000, 1_700_513_600, 1_700_000_000));
        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install_replies(&mut h, move |req| {
            let url = req["url"].as_str().unwrap();
            let spoofed = || FakeReply::refused(fetch_exit::TLS, CERT_WRONG_HOST);
            let down = online_in.load(Ordering::SeqCst) == 0;
            let (status, body) = match case {
                "renew" if down => return spoofed(),
                "servers" if down && url.contains("/logicals") => api_fail(429, 85131, "slow"),
                "dead" if down && url.ends_with("/auth/v4/sessions") => return spoofed(),
                "dead" if down => expired_token_api(req, || api_fail(400, 10013, "dead")),
                _ => guest_nl_api(req, ("u", "a", "r"), 10, &k1, || cert_ok(1_701_200_000, 1_701_100_000)),
            };
            FakeReply::ok(status, &body)
        });
        let mut events = h.hits("POST", "/events");
        let m = h.started().await;
        let failed = if case == "dead" { "proton_need_key" } else { "proton_renew_failed" };
        wait_event_reason(&mut events, failed).await;
        let (_, state) = h.get("/api/m/freevpn/state").await;
        assert_eq!((&state["protonErrorCode"], &state["protonErrorCause"]), (&json!(code), &json!(cause)), "{state}");

        online.store(1, Ordering::SeqCst);
        let (s, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(s, 200, "{case}: {v}");
        let (_, state) = h.get("/api/m/freevpn/state").await;
        assert!(state.get("protonErrorCode").is_none() && state.get("protonErrorCause").is_none(), "{state}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B73: отказ импорта называет плохой файл номером, а не только словами. Мутация: номер с 0, без `details`
// → красный.
#[tokio::test]
async fn refused_import_names_the_file() {
    let h = H::with_clock("fv-p-import-bad", 1_700_000_000).await;
    let m = h.started().await;
    let good = proton_conf(7, "203.0.113.55:51820", &b64_key(5));
    let (s, v) = h.post("/api/m/freevpn/proton/import", &json!({"confs": [good, "мусор"]})).await;
    assert_eq!((s, &v["code"], &v["details"]), (400, &json!("freevpn.invalid_input"), &json!({"conf": 2})), "{v}");
    assert_eq!(v["message"], "конфиг 2: в конфиге нет PrivateKey");
    let (s, v) = h.post("/api/m/freevpn/proton/import", &json!({"confs": []})).await;
    assert_eq!((s, v.get("details")), (400, None), "файлов нет — назвать нечего: {v}");
    assert_eq!(m.stop().await, exit::OK);
}
