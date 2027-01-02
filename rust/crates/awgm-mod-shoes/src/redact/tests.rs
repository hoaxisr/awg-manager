use super::*;
use crate::config::GroupKind;
use crate::link::parse;

const UUID: &str = "11111111-2222-4333-8444-555555555555";

fn learned(links: &[(&str, &str)]) -> Hidden {
    let nodes = links
        .iter()
        .map(|(key, link)| {
            let spec = parse(link).expect("a link");
            ProxyNode { key: (*key).to_owned(), host: spec.host, port: spec.port, proto: spec.proto }
        })
        .collect();
    let group = ProxyGroup { id: "p1".to_owned(), kind: GroupKind::Selector, uplink: None, nodes };
    let mut hidden = Hidden::default();
    hidden.learn(&[group]);
    hidden
}

// B87. Mutations: the host, the SNI, the host of the transport or a credential
// left in; the longest not first; the label not the node: red.
#[test]
fn b87_servers_and_credentials_of_the_nodes_go() {
    let vless = format!(
        "vless://{UUID}@de.example.com:443?security=tls&sni=front.example.net&type=ws&host=cdn.example.org&path=/secretpath"
    );
    let hidden = learned(&[("k1", vless.as_str()), ("k2", "trojan://s3cretpass@example.com:443")]);
    let line = format!(
        "Failed to connect to a.test:80: de.example.com front.example.net cdn.example.org /secretpath {UUID} s3cretpass example.com"
    );
    assert_eq!(
        hidden.hide(&line),
        "Failed to connect to a.test:80: px.p1.k1 px.p1.k1 px.p1.k1 *** *** *** px.p1.k2"
    );
}

// Mutations: the public key, the short id, the password of the obfuscation or
// the name of REALITY left in; a short credential cut: red.
#[test]
fn b87_every_kind_of_credential() {
    let key = "A".repeat(43);
    let reality = format!("vless://{UUID}@192.0.2.1:443?security=reality&pbk={key}&sid=0123456789ab&sni=cover.example");
    let hy2 = "hysteria2://hunter22@h.example:443?obfs=salamander&obfs-password=saltsalt&sni=s.example";
    let hidden = learned(&[("a", reality.as_str()), ("b", hy2), ("c", "trojan://pw@short.example:443")]);
    let line = format!("{key} 0123456789ab saltsalt hunter22 s.example cover.example pw");
    assert_eq!(hidden.hide(&line), "*** *** *** *** px.p1.b px.p1.a pw");
}

// Mutations: an address beside a server, the one after `TCP connect to`, or in
// brackets and lists kept; that of the LAN or of another line cut: red.
#[test]
fn b87_addresses_a_server_resolved_to() {
    let hidden = learned(&[("k", "trojan://p@node.example:443"), ("v6", "trojan://p@[2001:db8:0:0::1]:443")]);
    assert_eq!(
        hidden.hide("slow DNS lookup via udp://1.1.1.1: node.example:443 -> [203.0.113.5:443, [2001:db8::2]:443] in 1s"),
        "slow DNS lookup via udp://1.1.1.1: px.p1.k:443 -> ***, *** in 1s"
    );
    assert_eq!(
        hidden.hide("Failed to connect to 198.51.100.7:80: TCP connect to 203.0.113.5:443 timed out"),
        "Failed to connect to 198.51.100.7:80: TCP connect to *** timed out"
    );
    assert_eq!(hidden.hide("to [2001:db8::1]:443 and 192.168.1.5:5 of node.example"), "to [px.p1.v6]:443 and 192.168.1.5:5 of px.p1.k");
    let other = "Failed to connect to 198.51.100.7:80: refused";
    assert_eq!(hidden.hide(other), other);
    let none = "TCP connect to 203.0.113.5:443 timed out";
    assert_eq!(Hidden::default().hide(none), none);
}

// Mutation: what an earlier configuration had is forgotten: red.
#[test]
fn b87_a_removed_node_stays_hidden() {
    let mut hidden = learned(&[("k", "trojan://s3cretpass@node.example:443")]);
    hidden.learn(&[]);
    assert_eq!(hidden.hide("node.example s3cretpass"), "px.p1.k ***");
}

// The wrappers of beta 4. Mutations: either password of ShadowTLS, its name,
// the user of NaiveProxy or the password of AnyTLS left in: red.
#[test]
fn b87_credentials_of_anytls_naive_and_shadow_tls() {
    let hidden = learned(&[
        ("a", "anytls://anytls-secret@a.example:443?sni=cover.example"),
        ("n", "naive+https://naive-user:naive-secret@n.example:443"),
        ("s", "ss://aes-128-gcm:ss-secret@s.example:443?plugin=shadow-tls%3Bhost%3Dfront.example%3Bpassword%3Dtls-secret%3Bversion%3D3"),
    ]);
    let line = "anytls-secret cover.example naive-user naive-secret ss-secret tls-secret front.example";
    assert_eq!(hidden.hide(line), "*** px.p1.a *** *** *** *** px.p1.s");
}

// Mutations: the address left whole, the path by itself left, the query kept,
// or a server without a path touched: red.
#[test]
fn b87_the_path_of_a_dns_server_goes() {
    let mut hidden = Hidden::default();
    hidden.resolvers(&["https://dns.example:8443/q/personal-id?t=token".to_owned(), "udp://9.9.9.9".to_owned()]);
    assert_eq!(
        hidden.hide("invalid DNS URL 'https://dns.example:8443/q/personal-id?t=token': Https { path: \"/q/personal-id\" }, udp://9.9.9.9"),
        "invalid DNS URL 'https://dns.example:8443': Https { path: \"***\" }, udp://9.9.9.9"
    );
}
