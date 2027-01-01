use super::tests::PBK;
use super::*;
use crate::config::Secret;

fn anytls(link: &str) -> AnyTls {
    match parse(link).unwrap().proto {
        Proto::AnyTls(any) => any,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_link_is_tls_around_the_password() {
    let node = parse("anytls://p%40ss:w@h.example?sni=s.example&insecure=1&fp=firefox#n").unwrap();
    assert_eq!((node.name.as_str(), node.host.as_str(), node.port, node.notes.as_slice()), ("n", "h.example", 443, &[][..]));
    let tls = Tls {
        sni: Some("s.example".into()),
        alpn: vec!["h2".into(), "http/1.1".into()],
        verify: false,
        pins: Vec::new(),
        fingerprint: "firefox",
        vision: false,
    };
    let any = anytls("anytls://p%40ss:w@h.example?sni=s.example&insecure=1&fp=firefox");
    assert_eq!(any.password, Secret::new("p@ss:w"));
    assert_eq!(any.layers, Layers { security: Security::Tls(tls), transport: Transport::Tcp });
    assert_eq!((any.idle_check, any.idle_timeout, any.min_idle), (None, None, None));
    let any = anytls("anytls://p@h:8?alpn=h2&idle-session-check-interval=10&idle-session-timeout=20&min-idle-session=3");
    assert_eq!((any.idle_check, any.idle_timeout, any.min_idle), (Some(10), Some(20), Some(3)));
    assert!(matches!(any.layers.security, Security::Tls(ref t) if t.alpn == ["h2"] && t.verify));
    assert_eq!(anytls("anytls://p@h?min-idle-session=-1").min_idle, None);
}

#[test]
fn what_the_engine_would_refuse_is_refused_here() {
    for (link, refused) in [
        ("anytls://h:1", LinkError::from(BadLink::Credential)),
        ("anytls://@h:1", BadLink::Credential.into()),
        ("anytls://p@h:0", BadLink::Port.into()),
        ("anytls://p@h?sni=a%20b", BadLink::Sni.into()),
        // REALITY has no name to take from an address.
        (&format!("anytls://p@1.2.3.4?security=reality&pbk={PBK}"), BadLink::Sni.into()),
    ] {
        assert_eq!(parse(link), Err(refused), "{link}");
    }
}

// P49: what is kept of a node is found by this; it does not change with the
// protocols the module learns.
#[test]
fn a_key_stays_what_it_was() {
    let keys = [node_key("s1", "name"), node_key("src", "🇳🇱 NL")];
    assert_eq!(keys, ["1c823302375b", "3d33825d2e82"]);
}
