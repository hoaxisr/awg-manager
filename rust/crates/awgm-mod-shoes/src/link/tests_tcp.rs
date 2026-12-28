//! vless, trojan, ss and vmess links.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

use super::tests::{PBK, UUID, key};
use super::{LinkError, NodeSpec, Note, Proto, Security, Transport, Unsupported, BadLink, parse};

pub(super) fn vless(query: &str) -> Result<super::Vless, LinkError> {
    parse(&format!("vless://{UUID}@h.example:443?{query}")).map(|n| match n.proto {
        Proto::Vless(v) => v,
        other => panic!("{other:?}"),
    })
}

fn vmess_json(json: &str) -> Result<NodeSpec, LinkError> {
    parse(&format!("vmess://{}", STANDARD.encode(json)))
}

fn vmess(node: Result<NodeSpec, LinkError>) -> (NodeSpec, super::Vmess) {
    let node = node.unwrap();
    match node.proto.clone() {
        Proto::Vmess(v) => (node, v),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_vless_link_in_full() {
    let link = format!(
        " VLESS://{UUID}@h.example:8443?security=reality&pbk={PBK}&sni=s.example&fp=chrome&flow=xtls-rprx-vision#NL%201 "
    );
    let node = parse(&link).unwrap();
    assert_eq!((node.name.as_str(), node.host.as_str(), node.port), ("NL 1", "h.example", 8443));
    let Proto::Vless(v) = node.proto else { panic!() };
    assert_eq!((v.uuid.expose(), v.encryption, v.vision, v.layers.transport), (UUID, None, false, Transport::Tcp));
    let Security::Reality(r) = v.layers.security else { panic!() };
    assert!(r.vision, "Vision belongs to the security layer");
    assert_eq!(parse(&format!("vless://{UUID}@[::1]:443")).unwrap().name, "[::1]:443");
}

#[test]
fn only_a_version_4_uuid_reaches_the_engine() {
    let dashless = UUID.replace('-', "");
    assert!(parse(&format!("vless://{dashless}@h:1")).is_ok());
    for id in ["", "my-password", "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "11111111-2222-4333-7444-555555555555", "11111111-2222-1333-8444-555555555555"] {
        assert_eq!(parse(&format!("vless://{id}@h:1")), Err(Unsupported::Uuid.into()), "{id}");
        assert_eq!(parse(&format!("vmess://{id}@h:1")), Err(Unsupported::Uuid.into()), "{id}");
    }
}

#[test]
fn neither_a_refusal_nor_a_node_prints_a_secret() {
    let refused = format!("{:?}", parse(&format!("vless://{UUID}@h:1?type=grpc&encryption=none")));
    let link = format!(
        "vless://{UUID}@h:1?security=reality&pbk={PBK}&sid=abcd1234&type=ws&path=%2Fhidden&encryption=mlkem768x25519plus.native.0rtt.{}",
        key(32)
    );
    let node = format!("{:?}", parse(&link).unwrap());
    let password = format!("{:?}", parse("trojan://hunter2@h:1").unwrap());
    let text = format!("{refused}{node}{password}");
    for secret in [UUID, PBK, "abcd1234", "hidden", "mlkem", "hunter2"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

#[test]
fn the_server_stands_in_for_a_missing_name() {
    let host = |link: &str| match parse(link).unwrap().proto {
        Proto::Trojan(mut t) => t.layers.transport.host_mut().unwrap().clone().unwrap(),
        other => panic!("{other:?}"),
    };
    for transport in ["ws", "xhttp"] {
        assert_eq!(host(&format!("trojan://p@t.example:1?type={transport}")), "t.example");
        assert_eq!(host(&format!("trojan://p@[2001:db8::1]:1?type={transport}")), "[2001:db8::1]");
        assert_eq!(host(&format!("trojan://p@t.example:1?type={transport}&sni=2001:db8::2")), "[2001:db8::2]");
        assert_eq!(host(&format!("trojan://p@t.example:1?type={transport}&sni=s&host=c:8")), "c:8");
    }
    let reality = |server: &str, sni: &str| parse(&format!("vless://{UUID}@{server}:1?security=reality&pbk={PBK}{sni}"));
    assert!(reality("h.example", "").is_ok());
    assert!(reality("192.0.2.1", "&sni=s.example").is_ok());
    assert_eq!(reality("192.0.2.1", ""), Err(BadLink::Sni.into()));
    assert_eq!(reality("h.example", "&sni=192.0.2.1"), Err(BadLink::Sni.into()));
}

#[test]
fn trojan_has_tls_unless_told_otherwise() {
    let node = parse("trojan://p%40ss@t.example?peer=p.example&fp=safari#T").unwrap();
    assert_eq!((node.port, node.notes), (443, vec![Note::Fingerprint]));
    let Proto::Trojan(t) = node.proto else { panic!() };
    assert_eq!(t.password.expose(), "p@ss");
    assert!(matches!(t.layers.security, Security::Tls(tls) if tls.sni.as_deref() == Some("p.example")));
    let Proto::Trojan(t) = parse("trojan://pa@ss@h:1?security=none").unwrap().proto else { panic!() };
    assert_eq!((t.password.expose(), t.layers.security), ("pa@ss", Security::None));
    assert_eq!(parse("trojan://h:1"), Err(BadLink::Credential.into()));
}

fn ss(link: &str) -> (String, u16, &'static str, String, String) {
    let node = parse(link).unwrap();
    let Proto::Shadowsocks(s) = node.proto else { panic!() };
    (node.host, node.port, s.cipher, s.password.expose().to_string(), node.name)
}

#[test]
fn shadowsocks_in_three_spellings() {
    let want = |name: &str| ("h.example".to_string(), 8388, "aes-256-gcm", "p@ss:w".to_string(), name.to_string());
    assert_eq!(ss("ss://aes-256-gcm:p%40ss%3Aw@h.example:8388#n"), want("n"));
    let user = URL_SAFE_NO_PAD.encode("aes-256-gcm:p@ss:w");
    assert_eq!(ss(&format!("ss://{user}@h.example:8388/?x=1#n")), want("n"));
    let whole = STANDARD.encode("AES-256-GCM:p@ss:w@h.example:8388");
    assert_eq!(ss(&format!("ss://{whole}#n")), want("n"));
    let key = STANDARD.encode([7u8; 16]);
    assert_eq!(ss(&format!("ss://2022-blake3-aes-128-gcm:{key}@h:1")).2, "2022-blake3-aes-128-gcm");
}

#[test]
fn a_shadowsocks_2022_key_is_written_as_the_engine_reads_it() {
    let key = |n: u8, len: usize| STANDARD.encode(vec![n; len]);
    let (server, user) = (key(0xff, 32), key(0xfb, 32));
    let loose = |k: &str| k.trim_end_matches('=').replace('/', "_").replace('+', "-");
    let link = |keys: &str| parse(&format!("ss://2022-blake3-aes-256-gcm:{}@h:1", keys.replace('+', "%2B")));
    let password = |keys: &str| match link(keys).unwrap().proto {
        Proto::Shadowsocks(s) => s.password.expose().to_string(),
        other => panic!("{other:?}"),
    };
    assert_eq!(password(&loose(&user)), user);
    assert_eq!(password(&format!("{}:{}", loose(&server), loose(&user))), format!("{server}:{user}"));
    for bad in [format!("{server}:{}", key(1, 16)), format!("{}:{user}", key(1, 16)), format!("{server}:")] {
        assert_eq!(link(&bad), Err(Unsupported::SsKey.into()));
    }
}

#[test]
fn shadowsocks_refusals() {
    for (link, error) in [
        ("ss://rc4-md5:p@h:1", LinkError::from(Unsupported::Cipher)),
        ("ss://none:p@h:1", Unsupported::Cipher.into()),
        ("ss://aes-256-gcm:p@h:1/?plugin=obfs-local%3Bobfs%3Dhttp", Unsupported::Plugin.into()),
        ("ss://2022-blake3-aes-256-gcm:c2hvcnQ=@h:1", Unsupported::SsKey.into()),
        ("ss://2022-blake3-aes-256-gcm:a%3Ab@h:1", Unsupported::SsKey.into()),
        ("ss://2022-blake3-chacha20-poly1305:a%3Ab@h:1", Unsupported::SsIdentity.into()),
        ("ss://aes-256-gcm:@h:1", BadLink::Credential.into()),
        ("ss://aes-256-gcm:p@h", BadLink::Port.into()),
        ("ss://!!!@h:1", BadLink::Base64.into()),
    ] {
        assert_eq!(parse(link), Err(error), "{link}");
    }
}

#[test]
fn vmess_json_with_every_layer() {
    let json = format!(
        r#"{{"v":"2","ps":"DE","add":"v.example","port":"443","id":"{UUID}","aid":0,"scy":"auto",
        "net":"ws","type":"none","host":"w.example","path":"/w?ed=16","tls":"tls","alpn":"h2","fp":"chrome"}}"#
    );
    let (node, v) = vmess(vmess_json(&json));
    assert_eq!((node.name.as_str(), node.host.as_str(), node.port), ("DE", "v.example", 443));
    assert_eq!((v.uuid.expose(), v.cipher), (UUID, "any"));
    let Security::Tls(tls) = v.layers.security else { panic!() };
    assert_eq!((tls.sni.as_deref(), tls.alpn, tls.fingerprint), (Some("w.example"), vec!["http/1.1".to_string()], "chrome"));
    let Transport::Ws(ws) = v.layers.transport else { panic!() };
    assert_eq!((ws.host.as_deref(), ws.early_data), (Some("w.example"), Some(16)));

    for insecure in [r#""insecure":"1""#, r#""allowInsecure":true"#] {
        let json = format!(r#"{{"add":"h","port":80,"id":"{UUID}","tls":"tls",{insecure}}}"#);
        assert!(matches!(vmess(vmess_json(&json)).1.layers.security, Security::Tls(t) if !t.verify), "{insecure}");
    }
    let plain = format!(r#"{{"add":"[::1]","port":80,"id":"{UUID}","scy":"none","tls":""}}"#);
    let (node, v) = vmess(vmess_json(&plain));
    assert_eq!((node.name.as_str(), v.cipher, v.layers.security), ("[::1]:80", "none", Security::None));
}

#[test]
fn vmess_url_form() {
    let link = format!("vmess://chacha20-poly1305:{UUID}@h:8443?net=ws&tls=tls&sni=s#u");
    let (node, v) = vmess(parse(&link));
    assert_eq!((node.port, v.cipher), (8443, "chacha20-poly1305"));
    assert!(matches!(v.layers.security, Security::Tls(_)));
    assert!(matches!(v.layers.transport, Transport::Ws(_)));
}

#[test]
fn vmess_refusals() {
    let with = |extra: &str| vmess_json(&format!(r#"{{"add":"h","port":1,"id":"{UUID}",{extra}}}"#));
    assert_eq!(with(r#""aid":"1""#), Err(Unsupported::AlterId.into()));
    assert_eq!(with(r#""aid":99999999999"#), Err(BadLink::Field.into()));
    assert_eq!(with(r#""scy":"zero""#), Err(Unsupported::Cipher.into()));
    assert_eq!(with(r#""net":"tcp","type":"http""#), Err(Unsupported::HeaderObfs.into()));
    assert_eq!(with(r#""net":"grpc""#), Err(Unsupported::Grpc.into()));
    assert_eq!(parse(&format!("vmess://{UUID}@h:1?aid=2")), Err(Unsupported::AlterId.into()));
    assert_eq!(vmess_json(r#"{"add":"h","port":70000}"#), Err(BadLink::Port.into()));
    assert_eq!(vmess_json("[1]"), Err(BadLink::Json.into()));
    assert_eq!(parse("vmess://%%%"), Err(BadLink::Base64.into()));
    assert_eq!(parse("vmess://"), Err(BadLink::Base64.into()));
}
