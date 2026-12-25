//! Интеграционные тесты реального шифрованного TLS data-plane прокси Firefox VPN:
//! SOCKS5 + HTTP CONNECT + локальная ProxyAuth (407) поверх реального TLS HTTP/2 CONNECT и
//! HTTP/1.1 CONNECT (+ фрагментация ClientHello, 429 failover, 401 refresh).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use bytes::Bytes;
use rustls::ServerConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use crate::cancel::CancelToken;
use crate::config::{RuntimeConfig, TransportMode};
use crate::fxa::OAuthTokens;
use crate::guardian::now_unix;
use crate::proxy::{ProxyAuth, ProxyServer};
use crate::upstream::UpstreamController;

fn make_jwt(iat: i64, exp: i64, sub: &str) -> String {
    let hdr = B64_URL.encode(r#"{"alg":"RS256"}"#);
    let body = B64_URL
        .encode(serde_json::json!({"sub": sub, "iat": iat, "nbf": iat, "exp": exp}).to_string());
    format!("{hdr}.{body}.sig")
}

fn temp_data_dir(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "awgm-firefox-tls-e2e-{name}-{}-{}",
        std::process::id(),
        now_unix()
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

async fn spawn_mock_http<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
where
    F: Fn(&str, &str, &str, &str) -> (u16, Vec<(&'static str, String)>, String)
        + Send
        + Sync
        + 'static,
{
    let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ln.local_addr().unwrap();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = ln.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 2048];
                let header_end = loop {
                    let Ok(n) = s.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&raw[..header_end - 4]).to_string();
                let mut lines = head.split("\r\n");
                let req_line = lines.next().unwrap_or("");
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let mut cl = 0usize;
                let mut auth = String::new();
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            cl = v.trim().parse().unwrap_or(0);
                        } else if k.trim().eq_ignore_ascii_case("authorization") {
                            auth = v.trim().to_string();
                        }
                    }
                }
                let mut body = raw[header_end..].to_vec();
                while body.len() < cl {
                    let Ok(n) = s.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&buf[..n]);
                }
                body.truncate(cl);
                let body_str = String::from_utf8_lossy(&body).to_string();
                let (status, headers, resp_body) = h(method, path, &auth, &body_str);
                let mut resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp_body.len()
                );
                for (k, v) in headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("\r\n");
                resp.push_str(&resp_body);
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), task)
}

#[tokio::test]
async fn encrypted_tls_h2_proxy_socks5_http_connect_with_429_failover_and_401_refresh() {
    let dir = temp_data_dir("h2-e2e");

    let (cert_der, key_der) = crate::tls::generate_test_localhost_cert();
    let mut srv_cfg = ServerConfig::builder_with_provider(crate::tls::crypto_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der)
        .unwrap();
    srv_cfg.alpn_protocols = vec![b"h2".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(srv_cfg));

    let fastly_ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fastly_port = fastly_ln.local_addr().unwrap().port();
    let fastly_task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = fastly_ln.accept().await else {
                break;
            };
            let acc = acceptor.clone();
            tokio::spawn(async move {
                let Ok(tls) = acc.accept(tcp).await else {
                    return;
                };
                let Ok(mut h2_conn) = h2::server::handshake(tls).await else {
                    return;
                };
                while let Some(Ok((req, mut respond))) = h2_conn.accept().await {
                    let authority = req.uri().to_string();
                    if authority.ends_with(":22") {
                        let resp = http::Response::builder().status(403).body(()).unwrap();
                        let _ = respond.send_response(resp, true);
                        continue;
                    }
                    let resp = http::Response::builder().status(200).body(()).unwrap();
                    let mut send = respond.send_response(resp, false).unwrap();
                    let mut recv = req.into_body();
                    tokio::spawn(async move {
                        while let Some(Ok(chunk)) = recv.data().await {
                            let _ = recv.flow_control().release_capacity(chunk.len());
                            let _ = send.send_data(chunk, false);
                        }
                        let _ = send.send_data(Bytes::new(), true);
                    });
                }
            });
        }
    });

    let now = now_unix();
    let valid_jwt = make_jwt(now, now + 3600, "acc2");
    let refreshed_count = Arc::new(AtomicUsize::new(0));
    let refreshed_clone = Arc::clone(&refreshed_count);

    let (base_url, mock_task) = spawn_mock_http(move |method, path, auth, _body| {
        if method == "GET" && path == "/servers" {
            return (
                200,
                vec![],
                serde_json::json!({
                    "data": [{
                        "name": "Recommended",
                        "code": "REC",
                        "cities": [{
                            "name": "Auto",
                            "code": "auto",
                            "servers": [{
                                "hostname": "localhost",
                                "port": fastly_port
                            }]
                        }]
                    }]
                })
                .to_string(),
            );
        }
        if method == "GET" && path == "/api/v1/fpn/token" {
            if auth == "Bearer tok-acc1" {
                return (
                    429,
                    vec![
                        ("X-Quota-Limit", "53687091200".into()),
                        ("X-Quota-Remaining", "0".into()),
                        ("X-Quota-Reset", format!("{}", now + 86400)),
                    ],
                    r#"{"error":"quota exceeded"}"#.to_string(),
                );
            }
            if auth == "Bearer tok-acc2-old" {
                return (401, vec![], r#"{"error":"expired"}"#.to_string());
            }
            if auth == "Bearer tok-acc2-new" {
                return (
                    200,
                    vec![
                        ("X-Quota-Limit", "53687091200".into()),
                        ("X-Quota-Remaining", "50000000000".into()),
                        ("X-Quota-Reset", format!("{}", now + 86400)),
                    ],
                    serde_json::json!({"token": valid_jwt}).to_string(),
                );
            }
        }
        if method == "POST" && path == "/oauth/token" {
            refreshed_clone.fetch_add(1, Ordering::SeqCst);
            return (
                200,
                vec![],
                serde_json::json!({
                    "access_token": "tok-acc2-new",
                    "refresh_token": "ref-acc2",
                    "expires_in": 3600
                })
                .to_string(),
            );
        }
        (404, vec![], "{}".to_string())
    })
    .await;

    let cfg = RuntimeConfig {
        listen: "127.0.0.1:0".into(),
        data_dir: dir.clone(),
        transport: TransportMode::H2,
        fxa_endpoint: base_url.clone(),
        fxa_oauth_token_url: format!("{base_url}/oauth/token"),
        guardian_endpoint: base_url.clone(),
        serverlist_url: format!("{base_url}/servers"),
        ..RuntimeConfig::default()
    };

    let ctrl = Arc::new(
        UpstreamController::new(cfg)
            .unwrap()
            .with_extra_roots(vec![cert_der]),
    );
    ctrl.upsert_account_with_usage(
        "first@example.com",
        "acc1",
        &OAuthTokens {
            access_token: "tok-acc1".into(),
            refresh_token: "ref1".into(),
            expires_in: 3600,
            scope: String::new(),
            token_type: String::new(),
        },
        None,
    )
    .await
    .unwrap();
    ctrl.upsert_account_with_usage(
        "second@example.com",
        "acc2",
        &OAuthTokens {
            access_token: "tok-acc2-old".into(),
            refresh_token: "ref-acc2".into(),
            expires_in: 3600,
            scope: String::new(),
            token_type: String::new(),
        },
        None,
    )
    .await
    .unwrap();

    let proxy = ProxyServer::bind(
        "127.0.0.1:0",
        Arc::clone(&ctrl),
        Some(ProxyAuth {
            username: "u".into(),
            password: "p".into(),
        }),
    )
    .await
    .unwrap();
    let proxy_addr = proxy.local_addr().unwrap();
    let cancel = CancelToken::new();
    let p_cancel = cancel.clone();
    let proxy_task = tokio::spawn(async move { proxy.serve(p_cancel).await });

    // A. SOCKS5 с RFC 1929 auth через шифрованный TLS H2 CONNECT.
    {
        let mut s = TcpStream::connect(proxy_addr).await.unwrap();
        s.write_all(&[0x05, 0x01, 0x02]).await.unwrap();
        let mut r = [0u8; 2];
        s.read_exact(&mut r).await.unwrap();
        assert_eq!(r, [0x05, 0x02]);

        s.write_all(&[0x01, 0x01, b'u', 0x01, b'p']).await.unwrap();
        s.read_exact(&mut r).await.unwrap();
        assert_eq!(r, [0x01, 0x00]);

        let domain = b"example.com";
        let mut req = vec![0x05, 0x01, 0x00, 0x03, domain.len() as u8];
        req.extend_from_slice(domain);
        req.extend_from_slice(&443u16.to_be_bytes());
        s.write_all(&req).await.unwrap();

        let mut rep = [0u8; 10];
        s.read_exact(&mut rep).await.unwrap();
        assert_eq!(rep[1], 0x00);

        s.write_all(b"hello-socks5").await.unwrap();
        let mut echo = [0u8; 12];
        s.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"hello-socks5");
    }

    // B. HTTP CONNECT с Basic auth через тот же шифрованный TLS H2 пул.
    {
        let mut s = TcpStream::connect(proxy_addr).await.unwrap();
        let creds = B64_STD.encode("u:p");
        let req = format!(
            "CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut head = [0u8; 39];
        s.read_exact(&mut head).await.unwrap();
        assert!(String::from_utf8_lossy(&head).starts_with("HTTP/1.1 200"));

        s.write_all(b"hello-http").await.unwrap();
        let mut echo = [0u8; 10];
        s.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"hello-http");
    }

    // C. HTTP CONNECT без auth -> 407.
    {
        let mut s = TcpStream::connect(proxy_addr).await.unwrap();
        s.write_all(b"CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\n\r\n")
            .await
            .unwrap();
        let mut head = [0u8; 32];
        s.read_exact(&mut head).await.unwrap();
        assert!(String::from_utf8_lossy(&head).starts_with("HTTP/1.1 407"));
    }

    assert_eq!(refreshed_count.load(Ordering::SeqCst), 1);
    let snap = ctrl.snapshot().await;
    assert_eq!(snap.active_account_id, "acc2");
    assert!(snap.traffic.bytes_tx >= 22);
    assert!(snap.traffic.bytes_rx >= 22);

    cancel.cancel();
    proxy_task.await.unwrap();
    fastly_task.abort();
    mock_task.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn encrypted_tls_h1_transport_with_client_hello_fragmentation() {
    let (cert_der, key_der) = crate::tls::generate_test_localhost_cert();
    let mut srv_cfg = ServerConfig::builder_with_provider(crate::tls::crypto_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der)
        .unwrap();
    srv_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(srv_cfg));

    let h1_ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let h1_port = h1_ln.local_addr().unwrap().port();
    let h1_task = tokio::spawn(async move {
        let (tcp, _) = h1_ln.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let mut raw = Vec::new();
        let mut b = [0u8; 1];
        loop {
            let n = tls.read(&mut b).await.unwrap();
            assert!(n > 0);
            raw.push(b[0]);
            if raw.len() >= 4 && &raw[raw.len() - 4..] == b"\r\n\r\n" {
                break;
            }
        }
        let req_str = String::from_utf8_lossy(&raw);
        assert!(req_str.starts_with("CONNECT example.com:443 HTTP/1.1\r\n"));
        assert!(req_str.contains("Proxy-Authorization: Bearer h1-tok\r\n"));
        tls.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .unwrap();
        let mut buf = [0u8; 6];
        tls.read_exact(&mut buf).await.unwrap();
        tls.write_all(&buf).await.unwrap();
    });

    let h1 = crate::upstream::h1::H1ProxyTransport::new(
        "localhost".into(),
        h1_port,
        true,
        "h1-tok".into(),
        Some(Arc::new(vec![cert_der])),
    );
    assert!(matches!(
        h1.open_tunnel("evil.com:443\r\nX-Bad: 1").await,
        Err(crate::upstream::UpstreamError::InvalidAuthority(_))
    ));

    let mut stream = h1.open_tunnel("example.com:443").await.unwrap();
    stream.write_all(b"h1echo").await.unwrap();
    let mut got = [0u8; 6];
    stream.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"h1echo");
    h1_task.await.unwrap();
}

#[tokio::test]
async fn no_activation_controller_never_activates_refreshes_or_refetches() {
    let status = Arc::new(AtomicUsize::new(403));
    let requests = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let reqs = Arc::clone(&requests);
    let st = Arc::clone(&status);
    let (base_url, mock_task) = spawn_mock_http(move |method, path, auth, _body| {
        reqs.lock().unwrap().push((
            method.to_owned(),
            path.to_owned(),
            auth.to_owned(),
        ));
        if method == "GET" && path == "/api/v1/fpn/token" {
            return (st.load(Ordering::SeqCst) as u16, vec![], "{}".to_string());
        }
        if method == "POST" && path == "/api/v1/fpn/activate" {
            return (200, vec![], r#"{"subscribed":true}"#.to_string());
        }
        if method == "POST" && path == "/oauth/token" {
            return (
                200,
                vec![],
                serde_json::json!({
                    "access_token": "unexpected-refreshed-token",
                    "refresh_token": "unexpected-refresh",
                    "expires_in": 3600
                })
                .to_string(),
            );
        }
        if method == "GET" && path == "/servers" {
            return (200, vec![], r#"{"data":[]}"#.to_string());
        }
        (404, vec![], "{}".to_string())
    })
    .await;

    for code in [403usize, 404, 401] {
        status.store(code, Ordering::SeqCst);
        requests.lock().unwrap().clear();
        let dir = temp_data_dir(&format!("noact-{code}"));
        let cfg = RuntimeConfig {
            listen: "127.0.0.1:0".into(),
            data_dir: dir.clone(),
            no_activation: true,
            fxa_endpoint: base_url.clone(),
            fxa_oauth_token_url: format!("{base_url}/oauth/token"),
            guardian_endpoint: base_url.clone(),
            serverlist_url: format!("{base_url}/servers"),
            ..RuntimeConfig::default()
        };
        let ctrl = UpstreamController::new(cfg).unwrap();
        ctrl.upsert_account_with_usage(
            "noact@example.com",
            "noact-acc",
            &OAuthTokens {
                access_token: "tok-noact".into(),
                // Даже при наличии refresh_token режим no_activation не должен его использовать.
                refresh_token: "ref-noact".into(),
                expires_in: 3600,
                scope: String::new(),
                token_type: String::new(),
            },
            None,
        )
        .await
        .unwrap();

        let err = ctrl
            .open_tunnel("example.com:443")
            .await
            .err()
            .expect("режим no_activation обязан отказать без активации/refresh");
        let rendered = err.to_string();
        assert!(!rendered.contains("tok-noact"));
        assert!(!rendered.contains("ref-noact"));

        let log = requests.lock().unwrap().clone();
        assert_eq!(log.len(), 1, "code={code}, log={log:?}");
        assert_eq!(log[0].0, "GET");
        assert_eq!(log[0].1, "/api/v1/fpn/token");
        assert_eq!(log[0].2, "Bearer tok-noact");
        let _ = std::fs::remove_dir_all(&dir);
    }
    mock_task.abort();
}
