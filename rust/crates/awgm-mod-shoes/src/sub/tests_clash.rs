use serde_json::json;

use crate::config::Secret;
use crate::link::{BadLink, LinkError, NodeSpec, Note, Proto, Security, Transport, Unsupported};

use super::{BodyError, Item, parse_body};

const UUID: &str = "11111111-2222-4333-8444-555555555555";

fn node(entry: serde_json::Value) -> Result<NodeSpec, LinkError> {
    Item::Clash(entry).node()
}

/// An entry is the same node as the link that says the same.
fn same(entry: serde_json::Value, link: &str) {
    assert_eq!(node(entry), crate::link::parse(link), "{link}");
}

#[test]
fn each_protocol_is_the_node_its_link_is() {
    let pbk = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    same(
        json!({"name":"R","type":"vless","server":"h","port":"443","uuid":UUID,"flow":"xtls-rprx-vision",
               "tls":true,"servername":"s","client-fingerprint":"chrome",
               "reality-opts":{"public-key":pbk,"short-id":"0123"}}),
        &format!("vless://{UUID}@h:443?security=reality&pbk={pbk}&sid=0123&sni=s&fp=chrome&flow=xtls-rprx-vision#R"),
    );
    same(
        json!({"name":"W","type":"vless","server":"h","port":443,"uuid":UUID,"tls":true,"network":"ws",
               "ws-opts":{"path":"/a","max-early-data":2048,"early-data-header-name":"Sec-WebSocket-Protocol"},"skip-cert-verify":true,"alpn":["h2","h3"]}),
        &format!("vless://{UUID}@h:443?security=tls&type=ws&path=%2Fa&ed=2048&host=h&insecure=1&alpn=h2,h3#W"),
    );
    same(
        json!({"name":"T","type":"trojan","server":"h","port":1,"password":"p","sni":"s","network":"ws"}),
        "trojan://p@h:1?sni=s&type=ws&host=s#T",
    );
    same(
        json!({"name":"S","type":"ss","server":"h","port":1,"cipher":"aes-256-gcm","password":"p"}),
        "ss://aes-256-gcm:p@h:1#S",
    );
    same(
        json!({"name":"M","type":"vmess","server":"h","port":1,"uuid":UUID,"cipher":"auto","alterId":0,"tls":true}),
        &format!("vmess://{UUID}@h:1?tls=tls#M"),
    );
    same(
        json!({"name":"U","type":"tuic","server":"h","port":1,"uuid":UUID,"password":"p",
               "udp-relay-mode":"quic","congestion-controller":"bbr"}),
        &format!("tuic://{UUID}:p@h:1?udp_relay_mode=quic&congestion_control=bbr#U"),
    );
}

#[test]
fn hysteria2_hops_over_the_listed_ports() {
    let entry = json!({"type":"hysteria2","server":"h","port":443,"password":"p","ports":"5000-6000/7000",
        "hop-interval":30,"obfs":"salamander","obfs-password":"abcd","up":"50 Mbps","fingerprint":"ab".repeat(32),"ech-opts":{"enable":true}});
    let node = node(entry).unwrap();
    assert_eq!(node.notes, [Note::Bandwidth, Note::Ech]);
    let Proto::Hysteria2(h) = node.proto.clone() else { panic!() };
    assert_eq!((h.tls.pins, h.tls.verify), (vec!["ab".repeat(32)], false));
    let hopping = h.hopping.unwrap();
    assert_eq!((hopping.ports.as_str(), hopping.interval, h.obfs.unwrap().expose()), ("5000-6000,7000", Some((30, 30)), "abcd"));
}

#[test]
fn hysteria2_may_have_no_port_but_the_list() {
    let entry = |ports: &str| node(json!({"type":"hysteria2","server":"h","password":"p","ports":ports}));
    assert_eq!(entry("5000-6000/7000").unwrap().port, 5000);
    assert_eq!(entry("x"), Err(BadLink::Port.into()));
    assert_eq!(node(json!({"type":"trojan","server":"h","password":"p","ports":"1-2"})), Err(BadLink::Port.into()));
}

#[test]
fn a_websocket_entry() {
    let ws = |kind: &str, server: &str, opts: serde_json::Value| {
        let node = node(json!({"type":kind,"server":server,"port":1,"uuid":UUID,"password":"p","cipher":"auto",
                               "tls":true,"network":"ws","ws-opts":opts})).unwrap();
        let layers = match node.proto {
            Proto::Vless(v) => v.layers,
            Proto::Trojan(t) => t.layers,
            other => panic!("{other:?}"),
        };
        match (layers.security, layers.transport) {
            (Security::Tls(tls), Transport::Ws(ws)) => (tls.sni, ws),
            other => panic!("{other:?}"),
        }
    };
    let cdn = json!({"headers":{"host":"c.example","User-Agent":"x"},"max-early-data":2048});
    let (sni, got) = ws("vless", "192.0.2.1", cdn.clone());
    assert_eq!((sni.as_deref(), got.host.as_deref()), (Some("c.example"), Some("c.example")));
    assert_eq!(got.headers, [("User-Agent".to_string(), Secret::new("x"))]);
    assert_eq!(got.early_data, None, "this server looks for the data in the path");
    let (sni, got) = ws("trojan", "192.0.2.1", cdn);
    assert_eq!((sni.as_deref(), got.host.as_deref()), (Some("192.0.2.1"), Some("c.example")));
    assert_eq!(ws("vless", "2001:db8::1", json!({})).1.host.as_deref(), Some("[2001:db8::1]"));
}

#[test]
fn tuic_at_an_address_apart_from_its_name() {
    let entry = json!({"type":"tuic","server":"h","port":1,"ip":"192.0.2.1","uuid":UUID,"password":"p","disable-sni":true});
    let node = node(entry).unwrap();
    let Proto::Tuic(t) = node.proto else { panic!() };
    assert_eq!((node.host.as_str(), t.tls.sni.as_deref(), t.tls.no_sni), ("192.0.2.1", Some("h"), true));
}

#[test]
fn xhttp_options_come_over() {
    let entry = json!({"type":"vless","server":"h","port":1,"uuid":UUID,"tls":true,"network":"xhttp",
        "xhttp-opts":{"path":"/x","mode":"packet-up","headers":{"Host":"c","X-A":"b"},
                      "no-grpc-header":true,"session-placement":"query","reuse-settings":{}}});
    let Proto::Vless(v) = node(entry).unwrap().proto else { panic!() };
    let Transport::Xhttp(x) = v.layers.transport else { panic!() };
    assert_eq!((x.host.as_deref(), x.mode, x.no_grpc_header), (Some("c"), Some("packet-up"), true));
    assert_eq!(x.headers[0].0, "X-A");
    assert_eq!(x.options[0].0, "session_id_placement");
    assert!(matches!(v.layers.security, Security::Tls(_)));
}

#[test]
fn what_shoes_lacks_is_refused_by_the_same_rules() {
    let entry = |kind: &str, extra: serde_json::Value| {
        let mut e = json!({"type":kind,"server":"h","port":1,"uuid":UUID,"password":"p","cipher":"aes-256-gcm"});
        e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        node(e).unwrap_err()
    };
    for (kind, extra, code) in [
        ("wireguard", json!({}), Unsupported::Protocol),
        ("", json!({}), Unsupported::Protocol),
        ("vless", json!({"network":"grpc"}), Unsupported::Grpc),
        ("vless", json!({"network":"h2"}), Unsupported::Http2),
        ("vless", json!({"network":"http"}), Unsupported::HeaderObfs),
        ("vless", json!({"network":"ws","ws-opts":{"v2ray-http-upgrade":true}}), Unsupported::HttpUpgrade),
        ("vless", json!({"network":"xhttp","xhttp-opts":{"download-settings":{"server":"x"}}}), Unsupported::DownloadSettings),
        ("vmess", json!({"alterId":64}), Unsupported::AlterId),
        ("ss", json!({"plugin":"obfs"}), Unsupported::Plugin),
        ("ss", json!({"dialer-proxy":"other"}), Unsupported::DialerProxy),
        ("vless", json!({"shadow-tls-opts":{"password":"p"}}), Unsupported::Wrapper),
        ("vmess", json!({"tlsmirror-opts":{"x":"p"}}), Unsupported::Wrapper),
        ("trojan", json!({"restls-opts":{"password":"p"}}), Unsupported::Wrapper),
        ("trojan", json!({"jls-opts":{"password":"p"}}), Unsupported::Wrapper),
        ("trojan", json!({"ss-opts":{"enabled":true}}), Unsupported::Wrapper),
        ("hysteria2", json!({"realm-opts":{"enable":true}}), Unsupported::Realm),
        ("trojan", json!({"certificate":"x"}), Unsupported::ClientCertificate),
        ("trojan", json!({"name-cert-verify":"x"}), Unsupported::CertificateName),
    ] {
        assert_eq!(entry(kind, extra.clone()), code.into(), "{kind} {extra}");
    }
    assert_eq!(node(json!({"type":"ss","server":"a b","port":1})), Err(BadLink::Address.into()));
    assert_eq!(node(json!({"type":"ss","server":"h","port":0})), Err(BadLink::Port.into()));
    let off = json!({"type":"trojan","server":"h","port":1,"password":"p","dialer-proxy":"","shadow-tls-opts":{},
        "ss-opts":{"enabled":false,"password":"x"},"realm-opts":{"server-url":"x"},"smux":{"enabled":true}});
    assert_eq!(node(off).unwrap().notes, []);
}

fn names(text: &str) -> (Vec<String>, usize) {
    let body = parse_body(text.as_bytes()).unwrap();
    (body.entries.into_iter().map(|e| e.name).collect(), body.skipped)
}

#[test]
fn a_clash_document_with_anchors_and_repeats() {
    let text = r#"port: 7890
x-base: &base {type: trojan, port: 443, password: 0123}
proxies:
- {<<: *base, name: A, server: a.example}
- {<<: *base, name: A, server: b.example}
- {server: c.example}
- name: 7
  type: ss
  server: h
  port: 1
  cipher: aes-256-gcm
  password: true
proxy-groups: [{name: g, proxies: [A]}]
"#;
    assert_eq!(names(text), (vec!["A".to_string(), "7".to_string()], 2));
    let first = parse_body(text.as_bytes()).unwrap().entries.remove(0);
    let Proto::Trojan(t) = first.item.node().unwrap().proto else { panic!() };
    assert_eq!(t.password.expose(), "0123", "a number stays as written");
    assert!(!format!("{first:?}").contains("0123"));
    assert_eq!(names(r#"{"proxies":[{"name":"j"}]}"#).0, ["j"]);
}

#[test]
fn yaml_without_a_list_of_proxies() {
    assert_eq!(parse_body(b"proxies: []
"), Err(BodyError::Empty));
    assert_eq!(parse_body(b"proxies:
rules: []
"), Err(BodyError::Empty));
    assert_eq!(parse_body(br#"{"outbounds":[],"proxies-x":1}"#), Err(BodyError::NotLinks));
    // A link whose name says `proxies` is still a list of links.
    assert_eq!(names("trojan://p@h:1#proxies
").0, ["proxies"]);
}

#[test]
fn a_bomb_of_aliases_or_brackets_is_no_configuration() {
    let mut bomb = String::from("a0: &a0 [xxxxxxxxxxxxxxxx]
");
    for i in 1..11 {
        bomb += &format!("a{i}: &a{i} [*a{}, *a{}, *a{}, *a{}]
", i - 1, i - 1, i - 1, i - 1);
    }
    bomb += "proxies: [{name: a}]
";
    assert_eq!(parse_body(bomb.as_bytes()), Err(BodyError::Empty));
    let deep = format!("proxies: {}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert_eq!(parse_body(deep.as_bytes()), Err(BodyError::Empty));
    let nested = format!("x: {}1{}
proxies: [{{name: a}}]", "[".repeat(40), "]".repeat(40));
    assert_eq!(parse_body(nested.as_bytes()), Err(BodyError::Empty));
    assert_eq!(names(&format!("x: {}1{}
proxies: [{{name: a}}]", "[".repeat(20), "]".repeat(20))).0, ["a"]);
}

#[test]
fn anytls_and_shadow_tls_are_the_nodes_their_links_are() {
    same(
        json!({"name":"A","type":"anytls","server":"h","port":443,"password":"p","sni":"s","alpn":["h2"],
               "skip-cert-verify":true,"client-fingerprint":"firefox","idle-session-check-interval":10,
               "idle-session-timeout":20,"min-idle-session":1,"udp":true}),
        "anytls://p@h:443?sni=s&alpn=h2&insecure=1&fp=firefox&idle-session-check-interval=10&idle-session-timeout=20&min-idle-session=1#A",
    );
    let entry = |opts: serde_json::Value| {
        json!({"name":"S","type":"ss","server":"h","port":1,"cipher":"aes-128-gcm","password":"p",
               "plugin":"shadow-tls","client-fingerprint":"chrome","plugin-opts":opts})
    };
    same(
        entry(json!({"host":"f.example","password":"a;b","version":3,"alpn":["h2"]})),
        "ss://aes-128-gcm:p@h:1/?plugin=shadow-tls%3Bhost%3Df.example%3Bpassword%3Da%5C%3Bb%3Bversion%3D3&fp=chrome#S",
    );
    let old = entry(json!({"host":"f.example","password":"s","version":2}));
    assert_eq!(node(old), Err(Unsupported::Plugin.into()));
    let unknown = entry(json!({"host":"f.example","password":"s","version":3,"fingerprint":"ab"}));
    assert_eq!(node(unknown), Err(Unsupported::Plugin.into()));
}
