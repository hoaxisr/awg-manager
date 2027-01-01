use super::*;
use crate::config::Secret;

fn naive(link: &str) -> (Naive, Vec<Note>) {
    let node = parse(link).unwrap();
    match node.proto {
        Proto::Naive(naive) => (naive, node.notes),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_link_is_http2_over_tls_with_a_browsers_hello() {
    let (plain, notes) = naive("naive+https://us%65r:p%3Aw@h.example?alpn=http%2F1.1#n");
    assert_eq!((plain.username, plain.password, plain.padding, notes), (Secret::new("user"), Secret::new("p:w"), true, vec![]));
    let Security::Tls(tls) = plain.layers.security else { panic!() };
    assert_eq!((tls.alpn, tls.fingerprint, tls.verify), (vec!["h2".to_owned()], "chrome", true));
    assert_eq!(parse("NAIVE+HTTPS://u:p@h.example").unwrap().port, 443);
    let (bare, notes) = naive("naive+https://u:p@h:8?padding=False&extra-headers=X-A%3A1");
    assert_eq!((bare.padding, notes), (false, vec![Note::ExtraHeaders]));
    assert!(naive("naive+https://u:p@h?padding=true").0.padding);
}

#[test]
fn refusals() {
    for (link, refused) in [
        ("naive+quic://u:p@h:443#n", LinkError::from(Unsupported::NaiveQuic)),
        ("naive+https://h", BadLink::Credential.into()),
        ("naive+https://u@h", BadLink::Credential.into()),
        ("naive+https://:p@h", BadLink::Credential.into()),
        ("naive+https://u:@h", BadLink::Credential.into()),
    ] {
        assert_eq!(parse(link), Err(refused), "{link}");
    }
    assert_eq!(name_of("naive+quic://u:p@h#Q"), "Q");
    assert_eq!(name_of("naive+quic://u:p@h"), "naive+quic");
}
