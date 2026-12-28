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

pub(super) fn layered(query: &str) -> Layers {
    layers(&params(query)).unwrap().0
}

pub(super) fn refusal(query: &str) -> LinkError {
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
    for bad in ["a b:443", "я.example:443", "1.2.3.999:443", "a..b:443", "-a:443"] {
        assert_eq!(at(bad), Err(BadLink::Address), "{bad}");
    }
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
        pins: Vec::new(),
        fingerprint: "firefox",
        vision: false,
    };
    let query = "security=TLS&sni=a.example&alpn=h2,%20http%2F1.1,&allowInsecure=1&fp=Firefox";
    assert_eq!(layered(query).security, Security::Tls(tls));
    let reality = Reality {
        sni: Some("b.example".into()),
        public_key: crate::config::Secret::new(PBK),
        short_id: Some(crate::config::Secret::new("0a1b")),
        mldsa65_verify: Some(crate::config::Secret::new(key(1952))),
        fingerprint: "chrome",
        vision: false,
    };
    let query = format!("security=reality&servername=b.example&pbk={PBK}&sid=0a1b&pqv={}&fp=chrome", key(1952));
    assert_eq!(layered(&query).security, Security::Reality(reality));
}

#[test]
fn security_refusals() {
    assert_eq!(refusal("security=xtls"), Unsupported::Security.into());
    for query in [
        "security=reality".to_string(),
        "security=reality&pbk=short".to_string(),
        format!("security=reality&pbk={PBK}&sid=xyz"),
        format!("security=reality&pbk={PBK}&sid=00112233445566778"),
        format!("security=reality&pbk={PBK}&pqv={}", key(1951)),
        format!("security=reality&pbk={PBK}&pqv=%2B{}", &key(1952)[1..]),
    ] {
        assert_eq!(refusal(&query), BadLink::Reality.into(), "{query}");
    }
}

#[test]
fn the_hello_is_always_a_browsers() {
    for security in ["security=tls", &format!("security=reality&pbk={PBK}")] {
        let hello = |fp: &str| {
            let (l, notes) = layers(&params(&format!("{security}{fp}"))).unwrap();
            match l.security {
                Security::Tls(t) => (t.fingerprint, notes),
                Security::Reality(r) => (r.fingerprint, notes),
                Security::None => panic!(),
            }
        };
        assert_eq!(hello(""), ("chrome", vec![]));
        assert_eq!(hello("&fp=HelloChrome_120"), ("chrome", vec![]));
        assert_eq!(hello("&fp=hellofirefox_auto"), ("firefox", vec![]));
        assert_eq!(hello("&fp=safari"), ("chrome", vec![Note::Fingerprint]));
    }
}

fn tls(query: &str) -> Tls {
    match layered(&format!("security=tls&{query}")).security {
        Security::Tls(tls) => tls,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_transport_decides_the_alpn() {
    assert_eq!(tls("").alpn, ["h2", "http/1.1"]);
    assert_eq!(tls("alpn=http%2F1.1").alpn, ["http/1.1"]);
    assert_eq!(tls("type=ws&alpn=h2").alpn, ["http/1.1"], "an upgrade does not pass over h2");
    assert_eq!(tls("type=xhttp&alpn=http%2F1.1").alpn, ["http/1.1"]);
    for any in ["", "h2", "h2,h3", "http%2F1.1,h2"] {
        assert_eq!(tls(&format!("type=xhttp&alpn={any}")).alpn, [] as [&str; 0], "{any}");
    }
    assert_eq!(refusal("security=tls&type=xhttp&alpn=h3"), Unsupported::Http3.into());
    let long = "a".repeat(256);
    assert_eq!(tls(&format!("alpn={long},h2")).alpn, ["h2"]);
    assert_eq!(tls(&format!("alpn={}", "h2,".repeat(1000))).alpn.len(), 16);
}

#[test]
fn a_pin_stands_in_for_the_authorities() {
    let pin = "AB:cd:".repeat(16);
    for key in ["pinSHA256", "pcs"] {
        let tls = tls(&format!("{key}={}", pin.trim_end_matches(':')));
        assert_eq!((tls.pins, tls.verify), (vec!["ABcd".repeat(16)], false));
    }
    assert!(tls("").verify);
    for bad in ["abcd".to_string(), "xy".repeat(32)] {
        assert_eq!(refusal(&format!("security=tls&pcs={bad}")), BadLink::Pin.into());
    }
}

#[test]
fn the_name_of_the_handshake() {
    assert_eq!(tls("type=ws&host=c.example:8443").sni.as_deref(), Some("c.example"));
    assert_eq!(tls("host=c.example").sni.as_deref(), Some("c.example"));
    assert_eq!(tls("type=ws&host=c.example&sni=s.example").sni.as_deref(), Some("s.example"));
    assert_eq!(tls("type=ws&host=1.2.3.4").sni, None, "an address is not sent as a name");
    assert_eq!(tls("sni=1.2.3.4").sni.as_deref(), Some("1.2.3.4"));
    let long = format!("{}.example", "a".repeat(64));
    for bad in ["a%20b", "-a.example", "a-.example", "a..b", "%D1%8F.example", "1.2.3.999", "a.0x1f", &long] {
        assert_eq!(refusal(&format!("security=tls&sni={bad}")), BadLink::Sni.into(), "{bad}");
        assert!(layers(&params(&format!("sni={bad}"))).is_ok(), "no TLS, no name");
    }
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
    assert_eq!(ws("type=ws&path=%2Fp%3Fed%3D99999999"), (Some("/p".into()), None, Some(2048)));
    assert_eq!(ws("type=ws&path=%3Fed%3D0"), (None, None, None));
    assert_eq!(ws("type=ws"), (None, None, None));
    assert_eq!(ws("type=ws&ed=100"), (None, None, Some(100)));
    assert_eq!(ws("type=ws&ed=100&eh=Sec-WebSocket-Protocol"), (None, None, Some(100)));
    assert_eq!(ws("type=ws&ed=100&eh=X-Early"), (None, None, None));
}

#[test]
fn websocket_writes_nothing_past_its_line() {
    let path = |query: &str| match layered(&format!("type=ws&path={query}")).transport {
        Transport::Ws(ws) => ws.path.unwrap().expose().to_string(),
        other => panic!("{other:?}"),
    };
    assert_eq!(path("p%3Fa=%D1%8F"), "/p?a=%D1%8F");
    assert_eq!(path("%2Fa%2520b%20c%23d%0D%0AX%3A%20y"), "/a%20b%20c%23d%0D%0AX:%20y");
    assert_eq!(refusal(&format!("type=ws&path={}", "a".repeat(3000))), BadLink::Path.into());
    for host in ["a%0D%0AX:y", "u%40h", "a%2Fb", "%20", "a:b:c"] {
        for transport in ["ws", "xhttp"] {
            assert_eq!(refusal(&format!("type={transport}&host={host}")), BadLink::Host.into(), "{host}");
        }
    }
}

#[test]
fn every_missing_transport_has_its_own_code() {
    for (query, code) in [
        ("type=grpc", Unsupported::Grpc),
        ("mode=gun", Unsupported::Grpc),
        ("type=httpupgrade", Unsupported::HttpUpgrade),
        ("type=h2", Unsupported::Http2),
        ("type=http", Unsupported::Http2),
        ("type=kcp", Unsupported::Transport),
        ("type=tcp&headerType=HTTP", Unsupported::HeaderObfs),
        ("fm=%7B%7D", Unsupported::Finalmask),
    ] {
        assert_eq!(refusal(query), code.into(), "{query}");
    }
    for plain in ["type=raw&headerType=none", "type=tcp&mode=gun"] {
        assert_eq!(layered(plain).transport, Transport::Tcp, "{plain}");
    }
    assert!(matches!(layered("type=ws&headerType=http").transport, Transport::Ws(_)));
}
