//! The address, the name and the layers every protocol shares.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::spec::*;
use super::stream::layers;
use super::uri::{Params, b64, percent_decode, split_uri};

pub(super) const UUID: &str = "11111111-2222-4333-8444-555555555555";
/// 32 zero bytes, as REALITY writes a key.
pub(super) const PBK: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// `n` bytes as a key is written.
pub(super) fn key(n: usize) -> String {
    URL_SAFE_NO_PAD.encode(vec![9u8; n])
}

fn params(query: &str) -> Params {
    split_uri(&format!("h:1?{query}"), 443).unwrap().params
}

fn layered(query: &str) -> Layers {
    layers(&params(query)).unwrap().0
}

fn refusal(query: &str) -> LinkError {
    layers(&params(query)).unwrap_err()
}

#[test]
fn address_in_every_form() {
    let at = |text| split_uri(text, 443).map(|u| (u.host, u.port));
    assert_eq!(at("u@example.com:8443"), Ok(("example.com".into(), 8443)));
    assert_eq!(at("u@example.com"), Ok(("example.com".into(), 443)));
    assert_eq!(at("u@[2001:db8::1]:8443/path"), Ok(("2001:db8::1".into(), 8443)));
    assert_eq!(at("u@[2001:db8::1]"), Ok(("2001:db8::1".into(), 443)));
    assert_eq!(at("2001:db8::1"), Ok(("2001:db8::1".into(), 443)));
    assert_eq!(at("h:0"), Err(BadLink::Port));
    assert_eq!(at("h:65536"), Err(BadLink::Port));
    assert_eq!(at("h:99999999999999999999"), Err(BadLink::Port));
    assert_eq!(at("u@"), Err(BadLink::Address));
    assert_eq!(at(":443"), Err(BadLink::Address));
    assert_eq!(at("[zz]:443"), Err(BadLink::Address));
    assert_eq!(at("[::1]443"), Err(BadLink::Address));
    assert_eq!(at("[::1:443"), Err(BadLink::Address));
    assert_eq!(at("a b:443"), Err(BadLink::Address));
    assert_eq!(at("a\"\n:443"), Err(BadLink::Address));
    assert!(split_uri("h", 0).is_err());
}

#[test]
fn userinfo_keeps_at_and_slash_and_the_name_is_decoded() {
    let u = split_uri("pa@ss/word@h:443?a=1#%F0%9F%87%B3%20NL%2B1", 443).unwrap();
    assert_eq!((u.userinfo, u.host.as_str(), u.fragment.as_str()), ("pa@ss/word", "h", "🇳 NL+1"));
    assert_eq!(percent_decode("a%3a%3Ab+%zz%4"), "a::b+%zz%4");
}

#[test]
fn base64_in_any_spelling() {
    for text in ["+//+", "-__-", "+//\n+ "] {
        assert_eq!(b64(text), Some(vec![0xfb, 0xff, 0xfe]));
    }
    assert_eq!(b64("YQ=="), Some(b"a".to_vec()));
    assert_eq!(b64("YQ"), Some(b"a".to_vec()));
    assert_eq!(b64("a:b"), None);
}

#[test]
fn security_of_three_kinds() {
    assert_eq!(layered("").security, Security::None);
    assert_eq!(layered("security=none&sni=a&fp=safari").security, Security::None);
    let tls = Tls {
        sni: Some("a.example".into()),
        alpn: vec!["h2".into(), "http/1.1".into()],
        verify: false,
        fingerprint: Some("firefox"),
        vision: false,
    };
    let query = "security=TLS&sni=a.example&alpn=h2,%20http%2F1.1,&allowInsecure=1&fp=Firefox";
    assert_eq!(layered(query).security, Security::Tls(tls));
    let reality = Reality {
        sni: Some("b.example".into()),
        public_key: crate::config::Secret::new(PBK),
        short_id: Some(crate::config::Secret::new("0a1b")),
        mldsa65_verify: Some(crate::config::Secret::new("key")),
        fingerprint: Some("chrome"),
        vision: false,
    };
    let query = format!("security=reality&servername=b.example&pbk={PBK}&sid=0a1b&pqv=key&fp=chrome");
    assert_eq!(layered(&query).security, Security::Reality(reality));
}

#[test]
fn security_refusals_and_the_foreign_fingerprint() {
    assert_eq!(refusal("security=xtls"), Unsupported::Security.into());
    for query in [
        "security=reality".to_string(),
        "security=reality&pbk=short".to_string(),
        format!("security=reality&pbk={PBK}&sid=xyz"),
        format!("security=reality&pbk={PBK}&sid=00112233445566778"),
    ] {
        assert_eq!(refusal(&query), BadLink::Reality.into(), "{query}");
    }
    let (l, notes) = layers(&params("security=tls&fp=safari")).unwrap();
    assert!(matches!(l.security, Security::Tls(Tls { fingerprint: None, verify: true, sni: None, .. })));
    assert_eq!(notes, [Note::Fingerprint]);
}

#[test]
fn websocket_takes_early_data_out_of_the_path() {
    let ws = |query| match layered(query).transport {
        Transport::Ws(ws) => (ws.path.map(|p| p.expose().to_string()), ws.host, ws.early_data),
        other => panic!("{other:?}"),
    };
    let host = Some("c.example".to_string());
    assert_eq!(ws("type=ws&path=%2Fp%3Fed%3D2048&host=c.example"), (Some("/p".into()), host, Some(2048)));
    assert_eq!(ws("type=websocket&path=%2Fp%3Fa%3D1%26ed%3D9%26b"), (Some("/p?a=1&b".into()), None, Some(9)));
    assert_eq!(ws("type=ws&path=%2Fp%3Fed%3D99999999"), (Some("/p".into()), None, None));
    assert_eq!(ws("type=ws"), (None, None, None));
}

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
        r#"{"headers":{"Host":"a"}}"#,
        r#"{"headers":{"A B":"a"}}"#,
        r#"{"headers":{"X":" a"}}"#,
        r#"{"headers":{"X":"a\nb"}}"#,
        r#"{"headers":{"X":"a","x":"b"}}"#,
        r#"{"seqPlacement":"body"}"#,
        r#"{"sessionPlacement":"query"}"#,
        r#"{"uplinkHTTPMethod":"CONNECT"}"#,
        r#"{"uplinkHTTPMethod":"GET"}"#,
        r#"{"uplinkDataPlacement":"header"}"#,
    ] {
        assert_eq!(refusal(&extra(json)), Unsupported::XhttpOption.into(), "{json}");
    }
    assert!(layers(&params(&format!("{}&mode=packet-up", extra(r#"{"uplinkHTTPMethod":"GET"}"#)))).is_ok());
    assert_eq!(refusal(&extra(r#"{"downloadSettings":{"a":1}}"#)), Unsupported::DownloadSettings.into());
    assert_eq!(refusal("type=xhttp&extra=%5B1%5D"), BadLink::Extra.into());
    assert_eq!(refusal("type=xhttp&mode=fast"), Unsupported::XhttpOption.into());
}

#[test]
fn every_missing_transport_has_its_own_code() {
    for (query, code) in [
        ("type=grpc", Unsupported::Grpc),
        ("type=tcp&mode=gun", Unsupported::Grpc),
        ("type=httpupgrade", Unsupported::HttpUpgrade),
        ("type=h2", Unsupported::Http2),
        ("type=http", Unsupported::Http2),
        ("type=kcp", Unsupported::Transport),
        ("type=tcp&headerType=HTTP", Unsupported::HeaderObfs),
        ("fm=%7B%7D", Unsupported::Finalmask),
    ] {
        assert_eq!(refusal(query), code.into(), "{query}");
    }
    assert_eq!(layered("type=raw&headerType=none").transport, Transport::Tcp);
}
