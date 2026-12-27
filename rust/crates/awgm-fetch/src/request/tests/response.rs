use hyper::Method;

use super::*;
use crate::testkit::{Act, Validity, pki, serve_once};

#[tokio::test]
async fn post_roundtrip_writes_head_line_then_raw_binary_body() {
    let p = pki(Validity::Ok);
    let raw_body = vec![0x00, 0xff, 0xfe, b'\n', b'A', b'B'];
    let head = format!(
        "HTTP/1.1 201 Created\r\nContent-Length: {}\r\nX-Custom: Yes\r\nX-Custom: No\r\nSet-Cookie: a=1; Expires=Wed, 01 Jan 2031 00:00:00 GMT\r\nSet-Cookie: b=2\r\n\r\n",
        raw_body.len()
    );
    let (port, rx) = serve_once(p.server, Act::Respond(head, raw_body.clone())).await;
    let line = format!(
        r#"{{"method":"POST","url":"https://localhost:{port}/v1/x?y=1","headers":{{"Authorization":"Bearer SECRET_TOK","X-Custom":"v"}},"body":"payload"}}"#
    );
    let (resp_head, body) = answer(&line, &RunConfig::new(p.roots)).await;
    assert_eq!(resp_head.status, 201);
    assert_eq!(resp_head.headers.get("x-custom").map(String::as_str), Some("Yes, No"));
    assert_eq!(resp_head.headers.get("set-cookie").map(String::as_str), Some("a=1; Expires=Wed, 01 Jan 2031 00:00:00 GMT\nb=2"));
    assert_eq!(body, raw_body.as_slice());

    let got = rx.await.unwrap();
    let lower = got.to_ascii_lowercase();
    assert!(lower.starts_with("post /v1/x?y=1 http/1.1\r\n"), "{got}");
    assert!(lower.contains("authorization: bearer secret_tok\r\n"), "{got}");
    assert!(lower.contains("user-agent: awgm-fetch\r\n"), "{got}");
    assert!(got.ends_with("payload"), "{got}");
}

#[tokio::test]
async fn http_error_and_3xx_without_redirects_succeed_with_code_0() {
    let p = pki(Validity::Ok);
    for (status, head, body) in [
        (404u16, "HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\n\r\n", b"nope".to_vec()),
        (
            302u16,
            "HTTP/1.1 302 Found\r\nLocation: https://localhost:1/never\r\nContent-Length: 0\r\n\r\n",
            vec![],
        ),
    ] {
        let (port, _) = serve_once(p.server.clone(), Act::Respond(head.into(), body.clone())).await;
        let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/x"}}"#);
        let (resp_head, got_body) = answer(&line, &RunConfig::new(p.roots.clone())).await;
        assert_eq!(resp_head.status, status);
        assert_eq!(got_body, body.as_slice());
    }
}

#[tokio::test]
async fn head_ignores_large_declared_content_length() {
    let p = pki(Validity::Ok);
    let head = "HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n".to_string();
    let (port, _) = serve_once(p.server, Act::Respond(head, vec![])).await;
    let line = format!(r#"{{"method":"HEAD","url":"https://localhost:{port}/big","max":10}}"#);
    assert_empty_200(&line, &RunConfig::new(p.roots)).await;
}

#[tokio::test]
async fn status_304_not_modified_ignores_large_content_length_and_has_empty_body() {
    assert!(response_has_no_body(&Method::GET, hyper::StatusCode::NOT_MODIFIED));
    assert!(response_has_no_body(&Method::GET, hyper::StatusCode::NO_CONTENT));
    assert!(response_has_no_body(&Method::HEAD, hyper::StatusCode::OK));
    assert!(response_has_no_body(&Method::GET, hyper::StatusCode::CONTINUE));
    assert!(!response_has_no_body(&Method::GET, hyper::StatusCode::OK));
    assert!(!response_has_no_body(&Method::GET, hyper::StatusCode::FOUND));
    assert!(!response_has_no_body(&Method::GET, hyper::StatusCode::NOT_FOUND));

    let p = pki(Validity::Ok);
    // 304 с Content-Length выбранного представления > max и при включённых redirects:
    // по RFC 9110 §8.6/§15.4.5 тела нет, статус 304 отдаётся с кодом выхода 0.
    for (head, trailing) in [
        (
            "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nContent-Length: 99999999\r\n\r\n",
            Vec::new(),
        ),
        (
            "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nContent-Length: 99999999\r\n\r\n",
            b"unexpected-trailing-bytes-over-max".to_vec(),
        ),
        ("HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\n\r\n", Vec::new()),
    ] {
        let (port, _) = serve_once(p.server.clone(), Act::Respond(head.into(), trailing)).await;
        let line = format!(
            r#"{{"method":"GET","url":"https://localhost:{port}/item","headers":{{"If-None-Match":"\"v1\""}},"max":10,"redirects":2}}"#
        );
        let (resp_head, body) = answer(&line, &RunConfig::new(p.roots.clone())).await;
        assert_eq!(resp_head.status, 304);
        assert_eq!(resp_head.headers.get("etag").map(String::as_str), Some("\"v1\""));
        assert!(body.is_empty(), "304 не должен выдавать тело в stdout");
    }
}

#[tokio::test]
async fn status_204_no_content_ignores_content_length_and_has_empty_body() {
    let p = pki(Validity::Ok);
    // 204 без Content-Length, с нестандартным Content-Length > max и с лишними байтами после заголовков.
    for (method, head, trailing) in [
        ("DELETE", "HTTP/1.1 204 No Content\r\nX-Req: ok\r\n\r\n", Vec::new()),
        ("GET", "HTTP/1.1 204 No Content\r\nContent-Length: 99999999\r\n\r\n", Vec::new()),
        (
            "POST",
            "HTTP/1.1 204 No Content\r\nContent-Length: 99999999\r\n\r\n",
            b"unexpected-trailing-bytes-over-max".to_vec(),
        ),
    ] {
        let (port, _) = serve_once(p.server.clone(), Act::Respond(head.into(), trailing)).await;
        let line = format!(r#"{{"method":"{method}","url":"https://localhost:{port}/res","max":10}}"#);
        let (resp_head, body) = answer(&line, &RunConfig::new(p.roots.clone())).await;
        assert_eq!(resp_head.status, 204);
        assert!(body.is_empty(), "204 не должен выдавать тело в stdout");
    }
}
