//! Proxies and their nodes as shoes clients.

use super::*;
use crate::link::*;
use yaml_rust2::{Yaml, YamlLoader};

const UUID: &str = "11111111-2222-4333-8444-555555555555";
const PBK: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn node(key: &str, link: &str) -> ProxyNode {
    let spec = parse(link).unwrap_or_else(|error| panic!("{link}: {error:?}"));
    ProxyNode { key: key.to_owned(), host: spec.host, port: spec.port, proto: spec.proto }
}

fn proxy(kind: GroupKind, nodes: Vec<ProxyNode>) -> ProxyGroup {
    ProxyGroup { id: "p1".to_owned(), kind, uplink: None, nodes }
}

fn with(proxies: Vec<ProxyGroup>) -> EngineConfig {
    EngineConfig { proxies, ..minimal() }
}

/// The settings of the one client a link gives, below its name.
fn written(link: &str) -> String {
    let yaml = render(&with(vec![proxy(GroupKind::Selector, vec![node("k", link)])])).expect("renders");
    let (_, rest) = yaml.split_once("        - name: \"px.p1.k\"\n").expect("the client");
    let (client, _) = rest.split_once("\n\n").expect("the end of the group");
    client.lines().map(str::trim_start).collect::<Vec<_>>().join("\n")
}

/// The same as shoes reads it.
fn read(link: &str) -> Yaml {
    YamlLoader::load_from_str(&written(link)).expect("YAML").remove(0)
}

fn vless(query: &str) -> String {
    format!("vless://{UUID}@h.example:443?{query}")
}

#[test]
fn a_proxy_is_a_group_of_named_clients() {
    let nodes = || vec![node("b", "trojan://p@b.example:1?security=none"), node("a", "ss://aes-128-gcm:p@[2001:db8::1]:2")];
    let members = "  client_chains:\n\
        \x20   - chain:\n\
        \x20       - name: \"px.p1.b\"\n\
        \x20         bind_interface: \"nwg2\"\n\
        \x20         address: \"b.example:1\"\n\
        \x20         protocol: {type: trojan, password: \"p\"}\n\
        \x20   - chain:\n\
        \x20       - name: \"px.p1.a\"\n\
        \x20         bind_interface: \"nwg2\"\n\
        \x20         address: \"[2001:db8::1]:2\"\n\
        \x20         protocol: {type: shadowsocks, cipher: \"aes-128-gcm\", password: \"p\"}\n\n";
    let check = "  url: \"https://www.gstatic.com/generate_204\"\n  interval: 60\n";
    for (kind, head) in [
        (GroupKind::Selector, "  type: selector\n".to_owned()),
        (GroupKind::UrlTest, format!("  type: url-test\n{check}  tolerance: 50\n  lazy: false\n")),
        (GroupKind::Fallback, format!("  type: fallback\n{check}  lazy: false\n  close_on_failure: true\n")),
    ] {
        let uplink = Some("nwg2".to_owned());
        let config = with(vec![ProxyGroup { uplink, ..proxy(kind, nodes()) }]);
        let yaml = render(&config).expect("renders");
        assert!(yaml.contains(&format!("- client_group: \"px.p1\"\n{head}{members}")), "{yaml}");
    }
}

// B47: what goes to a proxy without a node fails, it is never direct.
#[test]
fn a_proxy_without_a_node_leads_nowhere() {
    let yaml = render(&with(vec![proxy(GroupKind::UrlTest, Vec::new())])).expect("renders");
    let group = "- client_group: \"px.p1\"\n  client_chains:\n    - chain:\n        - name: \"px.p1.none\"\n          \
        bind_interface: \"awgm.nolink\"\n          protocol: {type: direct}\n\n";
    assert!(yaml.contains(group), "{yaml}");
}

// B34, B71: one order for both, and an id that is the tag of a tunnel too is
// still the proxy. Mutations: the prefix of a tunnel for a proxy; an unknown one
// taken: red.
#[test]
fn a_proxy_is_a_target_and_a_member() {
    let of = |id: &str| ProxyGroup { id: id.to_owned(), ..proxy(GroupKind::Selector, Vec::new()) };
    let named = |id: &str| GroupMember::Proxy(id.to_owned());
    let mut config = with_groups(vec![Group {
        members: vec![named("t-work"), GroupMember::Tunnel("t-work".to_owned()), named("p1")],
        ..group("g", GroupKind::Fallback, &[])
    }]);
    config.proxies = vec![of("p1"), of("t-work")];
    config.rules[3].target = Target::Proxy("t-work".to_owned());
    config.rules[1].target = Target::Proxy("p1".to_owned());
    let yaml = render(&config).expect("renders");
    let members = "    - chain: \"px.t-work\"\n    - chain: \"via.t-work\"\n    - chain: \"px.p1\"\n\n";
    assert!(yaml.contains(&format!("  close_on_failure: true\n  client_chains:\n{members}")), "{yaml}");
    assert!(yaml.contains("\"example.org\"]}\n      client_chain: \"px.t-work\"\n"), "{yaml}");
    assert!(yaml.contains("{domain: [\"direct.example\"]}\n      client_chain: \"px.p1\"\n"), "{yaml}");
    config.proxies.pop();
    let unknown = ConfigError::UnknownProxy { id: "t-work".to_owned() };
    assert_eq!(error(&config), unknown);
    config.groups.clear();
    assert_eq!(error(&config), unknown);
}

#[test]
fn refused_proxies() {
    let one = || proxy(GroupKind::Selector, vec![node("k", "trojan://p@h.example")]);
    let refused = |proxies| {
        let refused = render_placed(&with(proxies)).expect_err("refused");
        (refused.field.expect("a place"), refused.error)
    };
    let twice = |tag: &str| ConfigError::DuplicateTunnelTag { tag: tag.to_owned() };
    let invalid = |tag: &str| ConfigError::InvalidTunnelTag { tag: tag.to_owned() };
    assert_eq!(refused(vec![one(), one()]), ("proxies[1]".to_owned(), twice("p1")));
    let named = ProxyGroup { id: "a.b".to_owned(), ..one() };
    assert_eq!(refused(vec![named]), ("proxies[0]".to_owned(), invalid("a.b")));
    let mut group = one();
    group.nodes.extend(one().nodes);
    assert_eq!(refused(vec![group]).1, twice("k"));
    let mut group = one();
    group.nodes[0].key = "a\"b".to_owned();
    assert_eq!(refused(vec![group]).1, invalid("a\"b"));
    let bound = ProxyGroup { uplink: Some("a b".to_owned()), ..one() };
    assert_eq!(refused(vec![bound]).1, ConfigError::InvalidInterface { value: "a b".to_owned() });
}

#[test]
fn protocols_over_tcp() {
    let id = format!("user_id: \"{UUID}\"");
    for (link, expected) in [
        (vless(""), format!("{{type: vless, {id}}}")),
        (vless("security=tls&flow=xtls-rprx-vision&sni=s.example&fp=firefox"), format!(
            "{{type: tls, sni_hostname: \"s.example\", alpn_protocols: [\"h2\", \"http/1.1\"], \
             client_hello: firefox, vision: true, protocol: {{type: vless, {id}}}}}")),
        (vless(&format!("security=reality&flow=xtls-rprx-vision&sni=s.example&pbk={PBK}&sid=01ab")), format!(
            "{{type: reality, public_key: \"{PBK}\", short_id: \"01ab\", sni_hostname: \"s.example\", \
             client_hello: chrome, vision: true, protocol: {{type: vless, {id}}}}}")),
        // Its own encryption takes Vision to itself.
        (vless(&format!("security=tls&alpn=h2&flow=xtls-rprx-vision&encryption=mlkem768x25519plus.native.0rtt.{PBK1}")), format!(
            "{{type: tls, alpn_protocols: [\"h2\"], client_hello: chrome, protocol: {{type: vless, {id}, \
             encryption: \"mlkem768x25519plus.native.0rtt.{PBK1}\", vision: true}}}}")),
        ("trojan://pa%40ss@h.example:443?alpn=h2&allowInsecure=1".to_owned(),
            "{type: tls, alpn_protocols: [\"h2\"], verify: false, client_hello: chrome, \
             protocol: {type: trojan, password: \"pa@ss\"}}".to_owned()),
        (format!("vmess://{UUID}@h.example:443?encryption=auto"), format!("{{type: vmess, cipher: \"any\", {id}}}")),
        ("ss://chacha20-ietf-poly1305:p@h.example:443".to_owned(),
            "{type: shadowsocks, cipher: \"chacha20-ietf-poly1305\", password: \"p\"}".to_owned()),
    ] {
        assert_eq!(written(&link), format!("address: \"h.example:443\"\nprotocol: {expected}"), "{link}");
    }
}

/// A key of X25519 that shoes does not refuse as a weak one.
const PBK1: &str = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk";

#[test]
fn quic_protocols_have_their_tls_beside_them() {
    let pin = "ab".repeat(32);
    let tuic = format!("tuic://{UUID}:p@h.example:443");
    let tuic_is = format!("type: tuic, uuid: \"{UUID}\", password: \"p\"");
    for (link, expected) in [
        ("hy2://p@h.example:443".to_owned(), "{type: hysteria2, password: \"p\"}".to_owned()),
        ("hy2://p@h.example:443,5000-6000?hop=10-30&obfs=salamander&obfs-password=salt&sni=s.example&insecure=1&alpn=h3".to_owned(),
            "{type: hysteria2, password: \"p\", obfs: {type: salamander, password: \"salt\"}, \
             hopping: {ports: \"443,5000-6000\", min_interval_secs: 10, max_interval_secs: 30}}\n\
             quic_settings: {sni_hostname: \"s.example\", alpn_protocols: [\"h3\"], verify: false}".to_owned()),
        // The default of shoes is the interval of a link without one.
        ("hy2://p@h.example:443?mport=5000-6000".to_owned(),
            "{type: hysteria2, password: \"p\", hopping: {ports: \"443,5000-6000\"}}".to_owned()),
        (format!("hy2://p@h.example:443?pinSHA256={pin}"), format!(
            "{{type: hysteria2, password: \"p\"}}\nquic_settings: {{server_fingerprints: [\"{pin}\"], verify: false}}")),
        (format!("{tuic}?udp_relay_mode=quic"), format!("{{{tuic_is}, udp_relay_mode: \"quic\"}}")),
        // `null`, not the absent field: that one means the server's name.
        (format!("{tuic}?disable_sni=1&sni=s.example"), format!("{{{tuic_is}}}\nquic_settings: {{sni_hostname: null}}")),
    ] {
        assert_eq!(written(&link), format!("address: \"h.example:443\"\nprotocol: {expected}"), "{link}");
    }
}

#[test]
fn a_pin_stands_in_for_the_authorities() {
    let pins = ["ab".repeat(32), "cd".repeat(32)];
    let tls = &read(&vless(&format!("security=tls&pcs={}", pins.join(","))))["protocol"];
    let given: Vec<_> = tls["server_fingerprints"].as_vec().expect("a list").iter().filter_map(Yaml::as_str).collect();
    assert_eq!((given, tls["verify"].as_bool()), (vec![&*pins[0], &*pins[1]], Some(false)));
}

#[test]
fn transports_stand_between_the_security_and_the_protocol() {
    let ws = "{type: websocket, matching_path: \"/a?b=1\", matching_headers: {? \"Host\" : \"c.example\"}, \
         max_early_data: 2048, early_data_header_name: \"Sec-WebSocket-Protocol\", protocol: {type: trojan, password: \"p\"}}";
    let link = "trojan://p@h.example:443?type=ws&host=c.example&path=%2Fa%3Fb%3D1%26ed%3D2048";
    let tls = "{type: tls, sni_hostname: \"c.example\", alpn_protocols: [\"http/1.1\"], client_hello: chrome, protocol: ";
    assert_eq!(written(link), format!("address: \"h.example:443\"\nprotocol: {tls}{ws}}}"));
    let plain = read("trojan://p@h.example:443?security=none&type=ws");
    assert!(plain["protocol"]["early_data_header_name"].is_badvalue(), "shoes refuses the name without data");
    assert_eq!(plain["protocol"]["matching_headers"]["Host"].as_str(), Some("h.example"));

    let extra = r#"{"noGRPCHeader":true,"xPaddingObfsMode":true,"xPaddingKey":"k","headers":{"X-A":"b"}}"#;
    let extra = extra.replace('"', "%22");
    let xhttp = format!("{{type: xhttp, path: \"/x\", host: \"c.example\", mode: \"stream-up\", no_grpc_header: true, \
         x_padding_obfs_mode: true, x_padding_key: \"k\", headers: {{? \"X-A\" : \"b\"}}, \
         protocol: {{type: vless, user_id: \"{UUID}\"}}}}");
    let link = vless(&format!("type=xhttp&path=%2Fx&host=c.example&mode=stream-up&extra={extra}"));
    assert_eq!(written(&link), format!("address: \"h.example:443\"\nprotocol: {xhttp}"));
}

// The header shoes would not read as a key is the one a stranger's server names.
#[test]
fn headers_of_a_websocket_go_into_the_file() {
    let name = "x".repeat(1100);
    let mut spec = node("k", "trojan://p@h.example:443?security=none&type=ws");
    let Proto::Trojan(Trojan { layers: Layers { transport: Transport::Ws(ws), .. }, .. }) = &mut spec.proto else { panic!() };
    ws.headers = vec![(name.clone(), Secret::new("v"))];
    let yaml = render(&with(vec![proxy(GroupKind::Selector, vec![spec])])).expect("renders");
    let read = YamlLoader::load_from_str(&yaml).expect("YAML").remove(0);
    let client = &read[2]["client_chains"][0]["chain"][0];
    assert_eq!(client["protocol"]["matching_headers"][name.as_str()].as_str(), Some("v"));
}

// P13: a value from a link cannot end its scalar, and shoes reads it as it was.
#[test]
fn a_password_stays_one_value() {
    let password = "a\"b\\c'\n- d: {e}\t\0\r #\u{85} \u{2028} \u{2029} \u{feff}\u{fffe}\u{ffff}\u{7f}😀";
    let encoded: String = password.bytes().map(|byte| format!("%{byte:02X}")).collect();
    let link = format!("trojan://{encoded}@h.example?security=none");
    assert_eq!(written(&link).lines().count(), 2);
    let raw = |c: char| "\n\r\t\0\u{85}\u{2028}\u{2029}\u{feff}\u{fffe}\u{ffff}".contains(c);
    assert!(!written(&link).replace('\n', "").contains(raw), "shoes takes the file for broken");
    assert_eq!(read(&link)["protocol"]["password"].as_str(), Some(password));
}

// P8, P14: the name is for the screen, and an empty field is not a value.
#[test]
fn neither_the_name_nor_an_empty_field_is_written() {
    for link in [vless("security=tls&sni=&alpn=#Secret%20name"), "hy2://p@h.example?sni=&alpn=#Secret%20name".to_owned()] {
        let text = written(&link);
        assert!(!text.contains("name") && !text.contains("\"\"") && !text.contains("[]"), "{text}");
    }
    let mut empty = node("k", "hy2://p@h.example?insecure=1");
    let Proto::Hysteria2(hy2) = &mut empty.proto else { panic!() };
    hy2.tls.sni = Some(String::new());
    let yaml = render(&with(vec![proxy(GroupKind::Selector, vec![empty])])).expect("renders");
    assert!(yaml.contains("quic_settings: {verify: false}\n"), "{yaml}");
}

// B10: other nodes are a reload, never a restart; the same ones are nothing.
#[test]
fn a_change_of_the_nodes_is_a_reload() {
    let running = with(vec![proxy(GroupKind::Selector, vec![node("k", "trojan://p@h.example#A")])]);
    let renamed = with(vec![proxy(GroupKind::Selector, vec![node("k", "trojan://p@h.example#B")])]);
    assert_eq!(apply_kind(&running, &renamed), Apply::Unchanged);
    assert_eq!(apply_kind(&running, &with(Vec::new())), Apply::Reload);
}

// P49: the same name in the same source is the same node.
#[test]
fn a_node_is_known_by_its_source_and_name() {
    let key = node_key("s1", "NL-1");
    assert_eq!(key, node_key("s1", "NL-1"));
    assert!(key.len() == 12 && key.bytes().all(|b| b.is_ascii_hexdigit()), "{key}");
    assert_eq!(key, "7fb1f69aea0e", "kept on disk: another way to make it loses the choices");
    for other in [node_key("s2", "NL-1"), node_key("s1", "NL-2"), node_key("s1N", "L-1")] {
        assert_ne!(key, other);
    }
}

// What shoes reads of the three wrappers of beta 4; the names are those of its
// `ClientProxyConfig`.
#[test]
fn anytls_naive_and_shadow_tls() {
    let tls = "type: tls, sni_hostname: \"s.example\", alpn_protocols: [\"h2\"], client_hello: chrome";
    assert_eq!(
        written("anytls://p@h:1?sni=s.example&alpn=h2&idle-session-check-interval=10&idle-session-timeout=20&min-idle-session=1"),
        format!(
            "address: \"h:1\"\nprotocol: {{{tls}, protocol: {{type: anytls, password: \"p\", \
             idle_session_check_interval_secs: 10, idle_session_timeout_secs: 20, min_idle_session: 1}}}}"
        ),
    );
    assert_eq!(
        written("naive+https://u:p@h:1?sni=s.example"),
        format!("address: \"h:1\"\nprotocol: {{{tls}, protocol: {{type: naiveproxy, username: \"u\", password: \"p\"}}}}"),
    );
    assert!(written("naive+https://u:p@h:1?padding=0").contains("password: \"p\", padding: false}"));
    assert_eq!(
        written("ss://aes-128-gcm:p@h:1?plugin=shadow-tls%3Bhost%3Df.example%3Bpassword%3Ds%3Bversion%3D3"),
        "address: \"h:1\"\nprotocol: {type: shadowtls, password: \"s\", sni_hostname: \"f.example\", \
         protocol: {type: shadowsocks, cipher: \"aes-128-gcm\", password: \"p\"}}",
    );
}
