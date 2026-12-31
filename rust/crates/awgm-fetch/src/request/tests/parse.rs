use std::time::Duration;

use awgm_proto::fetch::{DEFAULT_MAX_RESPONSE, DEFAULT_TIMEOUT_SEC, MAX_REDIRECTS, MAX_RESPONSE_LIMIT, MAX_TIMEOUT_SEC, exit};

use super::*;

#[test]
fn parse_request_line_enforces_single_line_and_bounds() {
    // Одна строка с и без завершающего \n / \r\n.
    for s in [
        r#"{"method":"GET","url":"https://example.test/"}"#,
        "{\"method\":\"GET\",\"url\":\"https://example.test/\"}\n",
        "{\"method\":\"GET\",\"url\":\"https://example.test/\"}\r\n",
    ] {
        let r = parse_request_line(s.as_bytes()).unwrap();
        assert_eq!(r.max, DEFAULT_MAX_RESPONSE);
        assert_eq!(r.timeout, Duration::from_secs(DEFAULT_TIMEOUT_SEC));
        assert_eq!(r.redirects, 0);
        assert!(r.bound.is_none());
    }

    // Неверные формы, пределы и неизвестные поля (в т.ч. rejectPrivateIps).
    let big_body = format!(r#"{{"method":"POST","url":"https://example.test/","body":"{}"}}"#, "a".repeat((1 << 20) + 1));
    let bad_cases: &[&[u8]] = &[
        b"",
        b"\n",
        b"not json",
        b"{\n\"method\":\"GET\",\"url\":\"https://example.test/\"\n}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\"}\n\n",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\"}\n{\"method\":\"GET\",\"url\":\"https://example.test/\"}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"rejectPrivateIps\":true}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"extra\":1}",
        b"{\"method\":\"CONNECT\",\"url\":\"https://example.test/\"}",
        b"{\"method\":\"GET\\r\\nX: 1\",\"url\":\"https://example.test/\"}",
        b"{\"method\":\"GET\",\"url\":\"http://example.test/\"}",
        b"{\"method\":\"GET\",\"url\":\"https://user@example.test/\"}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/#frag\"}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test:99999/\"}",
        b"{\"method\":\"GET\",\"url\":\"https://[::1]:99999/\"}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"max\":0}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"max\":16777217}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"timeoutSec\":0}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"timeoutSec\":301}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"redirects\":6}",
        b"{\"method\":\"POST\",\"url\":\"https://example.test/\",\"redirects\":1}",
        b"{\"method\":\"PUT\",\"url\":\"https://example.test/\",\"redirects\":1}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"dns\":[\"10.2.0.1\"]}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"interface\":\"eth0\",\"dns\":[]}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"interface\":\"bad/if\",\"dns\":[\"10.2.0.1\"]}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"interface\":\"eth0\",\"dns\":[\"not-an-ip\"]}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"interface\":\"eth0\",\"dns\":[\"10.2.0.1:53\"]}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"interface\":\"eth0\",\"dns\":[\"0.0.0.0\"]}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"Host\":\"evil\"}}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"Content-Length\":\"5\"}}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"Transfer-Encoding\":\"chunked\"}}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"Proxy-Authorization\":\"x\"}}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"X-A\":\"1\",\"x-a\":\"2\"}}",
        b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"X-A\":\"a\\r\\nb\"}}",
        big_body.as_bytes(),
    ];
    for case in bad_cases {
        let err = parse_request_line(case).unwrap_err();
        assert_eq!(err.code(), exit::USAGE, "{}: {err}", String::from_utf8_lossy(case));
    }

    // Интерфейс без dns: имя разрешит система, привязка остаётся.
    let bound = parse_request_line(br#"{"method":"GET","url":"https://example.test/","interface":"eth0"}"#).unwrap().bound.unwrap();
    assert_eq!((bound.interface.as_str(), bound.dns.len()), ("eth0", 0));

    // Граничные допустимые значения.
    let edge = r#"{"method":"HEAD","url":"https://example.test/","max":16777216,"timeoutSec":300,"redirects":5,"interface":"opkgtun0","dns":["10.2.0.1","2606:4700::1"]}"#;
    let r = parse_request_line(edge.as_bytes()).unwrap();
    assert_eq!(r.max, MAX_RESPONSE_LIMIT);
    assert_eq!(r.timeout, Duration::from_secs(MAX_TIMEOUT_SEC));
    assert_eq!(r.redirects, MAX_REDIRECTS);
    assert_eq!(r.bound.as_ref().unwrap().interface, "opkgtun0");
    assert_eq!(r.bound.as_ref().unwrap().dns.len(), 2);
}

#[test]
fn parse_error_does_not_leak_secrets() {
    let bad = br#"{"method":"GET","url":"https://example.test/p?k=TOP_SECRET_URL","headers":{"Authorization":"Bearer TOP_SECRET_HDR"},"body":"TOP_SECRET_BODY","badField":1}"#;
    let err = parse_request_line(bad).unwrap_err();
    assert_eq!(err.code(), exit::USAGE);
    let text = err.to_string();
    for secret in ["TOP_SECRET_URL", "TOP_SECRET_HDR", "TOP_SECRET_BODY", "Authorization", "badField"] {
        assert!(!text.contains(secret), "{text}");
    }
}
