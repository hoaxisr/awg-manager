use super::shadowtls::{plugin, plugin_spec};
use super::*;
use crate::config::Secret;

const SS: &str = "ss://aes-128-gcm:p@h:1/?plugin=";

fn encoded(spec: &str) -> String {
    spec.bytes().map(|b| format!("%{b:02X}")).collect()
}

#[test]
fn version_3_wraps_shadowsocks() {
    let spec = "shadow-tls;host=front.example;password=s;version=3;alpn=h2;skip-cert-verify=true";
    let node = parse(&format!("{SS}{}&fp=chrome#n", encoded(spec))).unwrap();
    let Proto::Shadowsocks(ss) = node.proto else { panic!() };
    assert_eq!(ss.shadow_tls, Some(ShadowTls { password: Secret::new("s"), sni: "front.example".into() }));
    assert_eq!((ss.password, node.notes), (Secret::new("p"), vec![Note::Fingerprint]));
    // A plain node has no handshake to dress.
    assert_eq!(parse("ss://aes-128-gcm:p@h:1?fp=chrome").unwrap().notes, []);
}

#[test]
fn a_mark_that_is_part_of_a_value_stays_in_it() {
    let password = r"a;b=c\d";
    let options = [("host", "h.example"), ("password", password), ("version", "3")];
    let spec = plugin_spec("shadow-tls", options.into_iter().map(|(k, v)| (k, v.to_owned())));
    assert_eq!(spec, r"shadow-tls;host=h.example;password=a\;b\=c\\d;version=3");
    assert_eq!(plugin(&spec).unwrap().password, Secret::new(password));
}

#[test]
fn refusals() {
    let host = "host=h.example";
    for (spec, refused) in [
        ("obfs-local;obfs=http".to_owned(), LinkError::from(Unsupported::Plugin)),
        (format!("shadowtls;{host};password=s;version=3"), Unsupported::Plugin.into()),
        (format!("shadow-tls;{host};password=s"), Unsupported::Plugin.into()),
        (format!("shadow-tls;{host};password=s;version=2"), Unsupported::Plugin.into()),
        (format!("shadow-tls;{host};password=s;version=1"), Unsupported::Plugin.into()),
        (format!("shadow-tls;{host};password=s;version=3;certificate=x"), Unsupported::Plugin.into()),
        ("shadow-tls;password=s;version=3".to_owned(), BadLink::Sni.into()),
        ("shadow-tls;host=a b;password=s;version=3".to_owned(), BadLink::Sni.into()),
        (format!("shadow-tls;{host};version=3"), BadLink::Credential.into()),
    ] {
        assert_eq!(parse(&format!("{SS}{}", encoded(&spec))), Err(refused), "{spec}");
    }
    for key in ["shadow-tls", "v2ray-plugin"] {
        assert_eq!(parse(&format!("ss://aes-128-gcm:p@h:1?{key}=e30")), Err(Unsupported::Plugin.into()), "{key}");
    }
}
