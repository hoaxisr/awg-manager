use awgm_proto::fetch::exit;

use super::super::open::resolve_redirect;
use super::*;
use crate::testkit::{Act, Validity, ok, pki, redirect, serve_once, serve_seq};

#[tokio::test]
async fn redirects_keep_headers_on_same_origin_and_strip_on_other_host() {
    let p = pki(Validity::Ok);
    let (b, rx_b) = serve_once(p.server.clone(), ok("final")).await;
    let redir_same = redirect("/step2");
    let redir_other = redirect(&format!("https://localhost:{b}/end"));
    let (a, mut rxs_a) = serve_seq(p.server, vec![redir_same, redir_other]).await;
    let line = format!(
        r#"{{"method":"GET","url":"https://localhost:{a}/start","headers":{{"Authorization":"Bearer SECRET","X-Custom":"1","User-Agent":"CustomUA"}},"redirects":2}}"#
    );
    let (resp_head, body) = answer(&line, &RunConfig::new(p.roots)).await;
    assert_eq!(resp_head.status, 200);
    assert_eq!(body, b"final");

    // Шаг 1 (тот же узел и порт): заголовки сохранены.
    let _first = rxs_a.remove(0).await.unwrap();
    let second = rxs_a.remove(0).await.unwrap().to_ascii_lowercase();
    assert!(second.contains("authorization: bearer secret\r\n"), "{second}");
    assert!(second.contains("x-custom: 1\r\n"), "{second}");
    assert!(second.contains("user-agent: customua\r\n"), "{second}");

    // Шаг 2 (другой порт/origin): заголовки запроса сняты, User-Agent сброшен на awgm-fetch.
    let third = rx_b.await.unwrap().to_ascii_lowercase();
    assert!(!third.contains("authorization"), "{third}");
    assert!(!third.contains("secret"), "{third}");
    assert!(!third.contains("x-custom"), "{third}");
    assert!(!third.contains("customua"), "{third}");
    assert!(third.contains("user-agent: awgm-fetch\r\n"), "{third}");
}

#[test]
fn redirect_to_port_out_of_range_is_rejected() {
    let base: hyper::Uri = "https://example.test:8443/a".parse().unwrap();
    for loc in ["https://example.test:99999/x", "//example.test:99999/x"] {
        assert_eq!(resolve_redirect(&base, loc).unwrap_err().code(), exit::DOWNLOAD, "{loc}");
    }
    assert_eq!(resolve_redirect(&base, "/x").unwrap().port_u16(), Some(8443));
    assert_eq!(resolve_redirect(&base, "https://[::1]:444/x").unwrap().port_u16(), Some(444));
}

#[tokio::test]
async fn redirect_limit_and_http_downgrade_return_code_10() {
    let p = pki(Validity::Ok);
    let redir_http = redirect("http://localhost:1/x");
    let (port, _) = serve_once(p.server.clone(), redir_http).await;
    let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/x","redirects":1}}"#);
    assert_no_download(&line, &RunConfig::new(p.roots.clone())).await;

    let redir_self = || redirect("/loop");
    let (port, _) = serve_seq(p.server.clone(), vec![redir_self(), redir_self()]).await;
    let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/x","redirects":1}}"#);
    assert_no_download(&line, &RunConfig::new(p.roots.clone())).await;

    // HEAD с redirects=1 следует по перенаправлению и сохраняет метод HEAD.
    let head_ok = Act::Respond("HTTP/1.1 200 OK\r\nContent-Length: 42\r\n\r\n".into(), vec![]);
    let (port, mut rxs) = serve_seq(p.server, vec![redir_self(), head_ok]).await;
    let line = format!(r#"{{"method":"HEAD","url":"https://localhost:{port}/x","redirects":1}}"#);
    assert_empty_200(&line, &RunConfig::new(p.roots)).await;
    let _ = rxs.remove(0).await.unwrap();
    let second = rxs.remove(0).await.unwrap();
    assert!(second.starts_with("HEAD /loop HTTP/1.1\r\n"), "{second}");
}
