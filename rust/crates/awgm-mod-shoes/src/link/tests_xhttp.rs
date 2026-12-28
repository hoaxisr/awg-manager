//! XHTTP and the rules its `extra` has to keep.

use super::spec::*;
use super::tests::{layered, refusal};

fn xhttp(query: &str) -> Xhttp {
    match layered(query).transport {
        Transport::Xhttp(x) => x,
        other => panic!("{other:?}"),
    }
}

fn extra(json: &str) -> String {
    let encoded: String = json.bytes().map(|b| format!("%{b:02X}")).collect();
    format!("type=xhttp&extra={encoded}")
}

#[test]
fn xhttp_with_extra() {
    let json = r#"{"xPaddingBytes":"100-1000","scMaxEachPostBytes":1000000,"scMinPostsIntervalMs":0,
        "noGRPCHeader":true,"headers":{"X-A":"b"},"xmux":{"maxConcurrency":1},
        "xPaddingKey":"unused","seqPlacement":"query","seqKey":"s","sessionIDPlacement":"path",
        "sessionIDKey":"unused","uplinkHTTPMethod":"put","downloadSettings":{}}"#;
    let got = xhttp(&format!("{}&path=%2Fx&mode=stream-up&security=tls&sni=d.example", extra(json)));
    let options: Vec<_> = got.options.iter().map(|(k, v)| (*k, v.expose())).collect();
    assert_eq!(
        options,
        [
            ("x_padding_bytes", "100-1000"),
            ("sc_max_each_post_bytes", "1000000"),
            ("uplink_http_method", "PUT"),
            ("seq_placement", "query"),
            ("seq_key", "s"),
        ]
    );
    assert_eq!(got.headers, [("X-A".to_string(), crate::config::Secret::new("b"))]);
    assert_eq!(got.host.as_deref(), Some("d.example"), "the SNI stands in for the host");
    assert_eq!((got.mode, got.no_grpc_header, got.padding_obfs), (Some("stream-up"), true, false));
    let got = xhttp("type=splithttp&mode=auto&host=e.example&sni=d.example&security=tls");
    assert_eq!((got.mode, got.host.as_deref(), got.path), (None, Some("e.example"), None));
    let got = xhttp(&extra(r#"{"xPaddingObfsMode":true,"xPaddingKey":"k","xPaddingMethod":"tokenish"}"#));
    let options: Vec<_> = got.options.iter().map(|(k, v)| (*k, v.expose())).collect();
    assert_eq!(options, [("x_padding_key", "k"), ("x_padding_method", "tokenish")]);
    assert!(got.padding_obfs);
}

#[test]
fn xhttp_refusals() {
    for json in [
        r#"{"xPaddingBytes":"9-1"}"#,
        r#"{"xPaddingBytes":"-1"}"#,
        r#"{"xPaddingBytes":"99999999999"}"#,
        r#"{"xPaddingBytes":[1]}"#,
        r#"{"seqPlacement":"body"}"#,
        r#"{"sessionPlacement":"query"}"#,
        r#"{"uplinkHTTPMethod":"CONNECT"}"#,
        r#"{"uplinkHTTPMethod":"GET"}"#,
        r#"{"uplinkDataPlacement":"header"}"#,
    ] {
        assert_eq!(refusal(&extra(json)), Unsupported::XhttpOption.into(), "{json}");
    }
    xhttp(&format!("{}&mode=packet-up", extra(r#"{"uplinkHTTPMethod":"GET"}"#)));
    assert_eq!(refusal(&extra(r#"{"downloadSettings":{"a":1}}"#)), Unsupported::DownloadSettings.into());
    assert_eq!(refusal("type=xhttp&extra=%5B1%5D"), BadLink::Extra.into());
    assert_eq!(refusal("type=xhttp&mode=fast"), Unsupported::XhttpOption.into());
}

#[test]
fn headers_of_the_link() {
    for headers in [
        r#"{"Host":"a"}"#.to_string(),
        r#"{"A B":"a"}"#.into(),
        r#"{"X":" a"}"#.into(),
        r#"{"X":"a\nb"}"#.into(),
        r#"{"X":"a","x":"b"}"#.into(),
        r#"{"X":1}"#.into(),
        r#"{"sec-websocket-key":"a"}"#.into(),
        r#"[]"#.into(),
        format!(r#"{{"X":"{}"}}"#, "a".repeat(9000)),
        format!("{{{}}}", (0..25).map(|i| format!(r#""X{i}":"a""#)).collect::<Vec<_>>().join(",")),
    ] {
        assert_eq!(refusal(&extra(&format!(r#"{{"headers":{headers}}}"#))), BadLink::Header.into(), "{headers}");
    }
}

#[test]
fn the_path_keeps_its_query_sound() {
    assert_eq!(xhttp("type=xhttp&path=%2F%D1%8F%20%3Fa%3Db").path.unwrap().expose(), "/я ?a=b");
    for path in ["%2F%3Fa%20b", "%2F%3Fa%0Ab", &"a".repeat(3000)] {
        assert_eq!(refusal(&format!("type=xhttp&path={path}")), BadLink::Path.into(), "{path}");
    }
}

/// Whether shoes would start with a node of this `extra` in `packet-up`.
#[track_caller]
fn check(json: &str, sound: bool) {
    let query = format!("{}&mode=packet-up&path=%2F%3Fown%3D1", extra(json));
    if sound {
        xhttp(&query);
    } else {
        assert_eq!(refusal(&query), Unsupported::XhttpOption.into(), "{json}");
    }
}

#[test]
fn sizes_shoes_would_not_start_with() {
    check(r#"{"xPaddingBytes":"1-65536"}"#, true);
    check(r#"{"xPaddingBytes":"1-65537"}"#, false);
    check(r#"{"scMaxEachPostBytes":"1-100"}"#, true);
    check(r#"{"scMaxEachPostBytes":"0-100"}"#, false);
}

#[test]
fn a_table_of_session_ids_gives_enough_of_them() {
    for (table, length, sound) in [
        ("hex", "8", true),
        ("hex", "7", false),
        ("number", "10-12", true),
        ("number", "9-12", false),
        ("Base62", "6", true),
        ("Base62", "5", false),
        ("ab", "31", true),
        ("ab", "30", false),
        ("ab", "31-256", true),
        ("ab", "31-257", false),
        ("aba", "200", false),
        ("a/b", "200", false),
        ("hex", "", false),
    ] {
        check(&format!(r#"{{"sessionIDTable":"{table}","sessionIDLength":"{length}"}}"#).replace(r#","sessionIDLength":"""#, ""), sound);
    }
}

#[test]
fn names_of_the_options_do_not_meet() {
    let session = |place: &str, key: &str| format!(r#""sessionIDPlacement":"{place}","sessionIDKey":"{key}""#);
    let seq = |place: &str, key: &str| format!(r#""seqPlacement":"{place}","seqKey":"{key}""#);
    let with = |parts: &[&str]| format!("{{{}}}", parts.join(","));
    check(&with(&[&session("header", "X-S"), &seq("header", "X-Q")]), true);
    check(&with(&[&session("header", "X-S"), &seq("header", "x-s")]), false);
    for key in ["Cookie", "Content-Type", "Host", "Referer", "a b", "X-Data-0"] {
        check(&with(&[&session("header", key)]), false);
    }
    check(&with(&[&session("query", "own")]), false);
    check(&with(&[&session("header", "X-S"), r#""headers":{"X-S":"1"}"#]), false);
    check(&with(&[r#""headers":{"X-Data-0":"1"}"#]), false);
    let data = |place: &str, key: &str| format!(r#""uplinkDataPlacement":"{place}","uplinkDataKey":"{key}""#);
    check(&with(&[&data("header", "X-D")]), true);
    check(&with(&[&data("cookie", "a b")]), false);
    check(&with(&[&data("cookie", "d"), &session("cookie", "d_1")]), false);
    check(&with(&[&data("cookie", "d"), r#""headers":{"Cookie":"a=b"}"#]), false);
    check(&with(&[r#""headers":{"Cookie":"a=b"}"#]), true);
    check(&with(&[r#""headers":{"Cookie":"X-Data_0=b"}"#]), false);
    let options = r#""uplinkHTTPMethod":"OPTIONS""#;
    check(&with(&[options, r#""headers":{"X":"b"}"#]), true);
    check(&with(&[options, r#""headers":{"Access-Control-Request-Method":"b"}"#]), false);
}

#[test]
fn padding_has_names_of_its_own() {
    let padded = |rest: &str| format!(r#"{{"xPaddingObfsMode":true{rest}}}"#);
    check(&padded(""), true);
    check(&padded(r#","xPaddingHeader":"Referer""#), true);
    check(&padded(r#","xPaddingHeader":"Host""#), false);
    check(&padded(r#","xPaddingKey":"a b""#), false);
    check(&padded(r#","xPaddingKey":"k","seqPlacement":"cookie","seqKey":"k""#), false);
    check(&padded(r#","headers":{"X-Padding":"1"}"#), false);
    check(&padded(r#","headers":{"Cookie":"a=b"}"#), false);
}
