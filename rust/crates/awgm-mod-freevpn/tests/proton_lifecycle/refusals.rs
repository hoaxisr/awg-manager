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
