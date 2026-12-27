use std::time::Duration;

use awgm_proto::fetch::exit;

use super::*;
use crate::testkit::{Act, Validity, ok, pki, pki_named, serve_once};

#[tokio::test]
async fn cert_errors_return_code_14_without_leaking_url_or_headers() {
    for (name, p, use_empty_roots) in [
        ("self-signed", pki(Validity::Ok), true),
        ("expired", pki(Validity::Expired), false),
        ("not-yet-valid", pki(Validity::NotYet), false),
        ("wrong-host", pki_named("other.example", Validity::Ok), false),
    ] {
        let (port, _) = serve_once(p.server, ok("hi")).await;
        let roots = if use_empty_roots { rustls::RootCertStore::empty() } else { p.roots };
        let line = format!(
            r#"{{"method":"POST","url":"https://localhost:{port}/p?k=SECRET_URL","headers":{{"Authorization":"Bearer SECRET_HDR"}},"body":"SECRET_BODY"}}"#
        );
        let err = refusal(&line, &RunConfig::new(roots)).await;
        assert_eq!(err.code(), exit::TLS, "{name}: {err:?}");
        let msg = err.to_string();
        for secret in ["localhost", "SECRET_URL", "SECRET_HDR", "SECRET_BODY", "other.example"] {
            assert!(!msg.contains(secret), "{name}: {msg}");
        }
        assert!(!msg.contains('\n'), "{name}: {msg}");
    }
}

#[tokio::test]
async fn network_timeout_and_max_limit_return_code_10() {
    let p = pki(Validity::Ok);
    // 1. Заявленный Content-Length > max — отказ до записи в stdout.
    let (port, _) = serve_once(p.server.clone(), ok("abcdef")).await;
    let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/big","max":3}}"#);
    let mut out = Vec::new();
    let err = run(parse_request_line(line.as_bytes()).unwrap(), &RunConfig::new(p.roots.clone()), &mut out)
        .await
        .unwrap_err();
    assert_eq!(err.code(), exit::DOWNLOAD, "{err:?}");
    assert!(out.is_empty(), "до записи заголовков stdout должен быть пуст");

    // 2. Поток без Content-Length > max.
    let act = Act::Respond("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".into(), b"abcdef".to_vec());
    let (port, _) = serve_once(p.server.clone(), act).await;
    let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/stream","max":3}}"#);
    assert_no_download(&line, &RunConfig::new(p.roots.clone())).await;

    // 3. Таймаут при молчании сервера.
    let (port, _) = serve_once(p.server, Act::Silent).await;
    let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/silent"}}"#);
    let mut cfg = RunConfig::new(p.roots);
    cfg.test_timeout_override = Some(Duration::from_millis(200));
    assert_no_download(&line, &cfg).await;
}

#[tokio::test]
async fn nonexistent_interface_fails_closed_without_fallback() {
    let p = pki(Validity::Ok);
    let (port, mut rx) = serve_once(p.server, ok("direct")).await;
    let line = format!(
        r#"{{"method":"GET","url":"https://127.0.0.1:{port}/x","interface":"awgm_missing0","dns":["10.2.0.1"]}}"#
    );
    assert_no_download(&line, &RunConfig::new(p.roots)).await;
    assert!(rx.try_recv().is_err(), "запрос не должен уйти по прямому маршруту");
}
