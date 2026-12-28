//! Vision and VLESS' own encryption.

use super::tests::key;
use super::tests_tcp::vless;
use super::{Security, Unsupported};
use crate::config::Secret;

fn encrypted(rest: &str) -> String {
    format!("encryption=mlkem768x25519plus.{rest}")
}

#[test]
fn vision_goes_where_the_encryption_says() {
    let v = vless("security=tls&flow=XTLS-rprx-vision-udp443").unwrap();
    assert!(matches!(v.layers.security, Security::Tls(t) if t.vision) && !v.vision);
    let own = encrypted(&format!("native.0rtt.{}", key(32)));
    for layers in ["security=tls&", "", "security=tls&type=ws&", "type=xhttp&"] {
        let v = vless(&format!("{layers}flow=xtls-rprx-vision&{own}")).unwrap();
        assert!(v.vision, "{layers}");
        assert!(!matches!(v.layers.security, Security::Tls(t) if t.vision));
    }
    assert_eq!(vless("flow=xtls-rprx-vision").unwrap_err(), Unsupported::Flow.into());
    assert_eq!(vless("security=tls&flow=xtls-rprx-direct").unwrap_err(), Unsupported::Flow.into());
    let over_ws = vless("security=tls&type=ws&flow=xtls-rprx-vision").unwrap_err();
    assert_eq!(over_ws, Unsupported::VisionTransport.into());
}

#[test]
fn what_stands_for_no_encryption() {
    for junk in ["none", "Auto", "zero", "aes-128-gcm", "chacha20-poly1305", ""] {
        assert_eq!(vless(&format!("encryption={junk}")).unwrap().encryption, None, "{junk}");
    }
    assert_eq!(vless("encryption=rot13").unwrap_err(), Unsupported::Encryption.into());
}

#[test]
fn encryption_is_whole_or_refused() {
    let (x, m) = (key(32), key(1184));
    for rest in [
        format!("native.0rtt.{x}"),
        format!("xorpub.1rtt.{m}"),
        format!("random.0rtt.{x}.{m}.{x}"),
        format!("native.0rtt.100-35-35.{x}"),
        format!("native.0rtt.100-111-1111.75-0-111.50-0-3333.{x}"),
        format!("native.0rtt.100-35-65553.0-0-30000.{x}"),
    ] {
        let kept = vless(&encrypted(&rest)).unwrap().encryption;
        assert_eq!(kept, Some(Secret::new(format!("mlkem768x25519plus.{rest}"))), "{rest}");
    }
    for rest in [
        "key".to_string(),
        "native.0rtt".into(),
        "native.0rtt.100-35-35".into(),
        format!("plain.0rtt.{x}"),
        format!("native.2rtt.{x}"),
        format!("native.0rtt.{}", key(31)),
        format!("native.0rtt.{x}."),
        format!("native.0rtt.{}%2B", &x[1..]),
        format!("native.0rtt.99-35-35.{x}"),
        format!("native.0rtt.100-34-35.{x}"),
        format!("native.0rtt.100-36-35.{x}"),
        format!("native.0rtt.100-35.{x}"),
        format!("native.0rtt.100-35-35-1.{x}"),
        format!("native.0rtt.100-35-35.101-0-1.{x}"),
        format!("native.0rtt.100-35-65000.0-0-0.0-0-554.{x}"),
        format!("native.0rtt.100-35-35.0-0-30001.{x}"),
        format!("native.0rtt.100-35-4294967295.0-0-0.0-0-9.{x}"),
    ] {
        assert_eq!(vless(&encrypted(&rest)).unwrap_err(), Unsupported::Encryption.into(), "{rest}");
    }
}

#[test]
fn keys_no_secret_comes_from() {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let sound = |bytes: &[u8]| vless(&encrypted(&format!("native.0rtt.{}", URL_SAFE_NO_PAD.encode(bytes)))).is_ok();
    let mut point = [0u8; 32];
    assert!(!sound(&point));
    point[31] = 0x80;
    assert!(!sound(&point), "the top bit is not read");
    point[0] = 9;
    assert!(sound(&point));
    // 3328 is the last coefficient there is, in either half of three bytes.
    for (at, value, ok) in [(0, 3328u32, true), (0, 3329, false), (12, 3328, true), (12, 3329, false)] {
        let mut mlkem = [0u8; 1184];
        mlkem[1152..].fill(0xff);
        mlkem[1149..1152].copy_from_slice(&(value << at).to_le_bytes()[..3]);
        assert_eq!(sound(&mlkem), ok, "{at} {value}");
    }
}
