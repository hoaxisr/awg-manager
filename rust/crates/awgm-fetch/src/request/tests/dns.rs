use std::net::{IpAddr, Ipv4Addr};

use awgm_net::{build_dns_reply, serve_dns};
use tokio::net::UdpSocket;

use super::*;
use crate::testkit::{Validity, ok, pki, pki_named, serve_once};

#[tokio::test]
async fn dedicated_dns_resolves_custom_host_and_fails_closed_on_dns_error() {
    let p = pki_named("custom.vpn.test", Validity::Ok);
    let (port, _) = serve_once(p.server, ok("via-custom-dns")).await;
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dns_addr = udp.local_addr().unwrap();
    tokio::spawn(serve_dns(udp, |q| build_dns_reply(q, 0, false, &[IpAddr::V4(Ipv4Addr::LOCALHOST)])));
    let line = format!(
        r#"{{"method":"GET","url":"https://custom.vpn.test:{port}/ok","interface":"wg0","dns":["10.2.0.1"]}}"#
    );
    let mut cfg = RunConfig::new(p.roots.clone());
    cfg.test_dns_override = Some((None, vec![dns_addr]));
    let (head, body) = answer(&line, &cfg).await;
    assert_eq!(head.status, 200);
    assert_eq!(body, b"via-custom-dns");

    // Если выделенный DNS ответил отказом — даже для localhost нет отката на системный DNS.
    let dead_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dead_dns = dead_udp.local_addr().unwrap();
    tokio::spawn(serve_dns(dead_udp, |q| build_dns_reply(q, 2, false, &[])));
    let p2 = pki(Validity::Ok);
    let (port2, _) = serve_once(p2.server, ok("never")).await;
    let line2 = format!(
        r#"{{"method":"GET","url":"https://localhost:{port2}/x","interface":"wg0","dns":["10.2.0.1"]}}"#
    );
    let mut cfg2 = RunConfig::new(p2.roots);
    cfg2.test_dns_override = Some((None, vec![dead_dns]));
    assert_no_download(&line2, &cfg2).await;
}

#[tokio::test]
async fn interface_without_dns_uses_system_names_and_keeps_binding() {
    let p = pki(Validity::Ok);
    let (port, mut rx) = serve_once(p.server, ok("bound")).await;
    let line = |iface: &str| format!(r#"{{"method":"GET","url":"https://localhost:{port}/x","interface":"{iface}"}}"#);
    let cfg = RunConfig::new(p.roots);
    // Мимо интерфейса соединение не идёт.
    assert_no_download(&line("awgmnone0"), &cfg).await;
    assert!(rx.try_recv().is_err());
    let (head, body) = answer(&line("lo"), &cfg).await;
    assert_eq!((head.status, body.as_slice()), (200, &b"bound"[..]));
}

/// Зона `.invalid` не существует нигде (RFC 6761). Мутация: печатать `e.kind()` → в тексте «uncategorized error».
#[tokio::test]
async fn unresolved_name_is_told_in_plain_words() {
    for iface in ["", r#","interface":"lo""#] {
        let err = refusal(&format!(r#"{{"method":"GET","url":"https://awgm.invalid/x"{iface}}}"#), &RunConfig::web()).await;
        assert!(matches!(&err, RequestError::Network(m) if m == "домен сервера не определился"), "{err:?}");
    }
}
