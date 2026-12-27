//! Тесты WebSocket-апгрейда.

use super::*;

// Мутации: не ставить `Connection`/`Upgrade` заново модулю; клиенту; соединение с модулем без
// `with_upgrades` → красный.
#[tokio::test]
async fn proxy_upgrade_tunnels_bytes_both_ways() {
    let x = px().await;
    let (addr, _conns, _accept) = listen(&x).await;
    let (mut c, mut m, req, resp) = opened(&x, addr, "/api/m/hello/ws?cols=80").await;
    assert_eq!(req[0], "GET /api/m/hello/ws?cols=80 HTTP/1.1");
    for l in ["connection: upgrade", "upgrade: websocket", "sec-websocket-version: 13", "sec-websocket-key: dGhlIHNhbXBsZQ=="] {
        assert!(has(&req, l), "{l}: {req:?}");
    }
    assert!(has(&req, &format!("awgm-core-version: {}", crate::VERSION)), "{req:?}");
    assert_eq!(resp[0], "HTTP/1.1 101 Switching Protocols");
    for l in ["connection: upgrade", "upgrade: websocket", "sec-websocket-accept: x"] {
        assert!(has(&resp, l), "{l}: {resp:?}");
    }
    assert!(!resp.iter().any(|l| l.starts_with("set-cookie")), "{resp:?}");
    for i in 0..3 {
        c.write_all(format!("к модулю {i}").as_bytes()).await.unwrap();
        reads(&mut m, &format!("к модулю {i}")).await;
        m.write_all(format!("к клиенту {i}").as_bytes()).await.unwrap();
        reads(&mut c, &format!("к клиенту {i}")).await;
    }
    drop(c);
    ends(&mut m).await;
    x.fin().await;
}

// Мутация: `Upgrade` мимо `strip` → `Cookie` у модуля, красный.
#[tokio::test]
async fn proxy_upgrade_strips_credentials() {
    let x = px().await;
    let req = Request::builder()
        .uri("/api/m/hello/x")
        .header("Connection", "upgrade, X-Secret")
        .header("Upgrade", "websocket")
        .header("X-Secret", "1")
        .header("Cookie", "sid=1")
        .header("Authorization", "Basic eDp5");
    assert_eq!(x.send(req, "").await.status(), StatusCode::OK);
    let h = x.seen.lock().unwrap()[0].2.clone();
    for gone in ["cookie", "authorization", "x-secret"] {
        assert!(h.get(gone).is_none(), "{gone}: {h:?}");
    }
    assert_eq!(h.get_all("connection").iter().collect::<Vec<_>>(), ["upgrade"]);
    x.fin().await;
}

// Мутации: снять условие метода, версии, значения `Upgrade` или токена `Connection` → запрос у
// модуля; `Connection` целиком, с учётом регистра или только первая строка → 400 на годный. Красный.
#[tokio::test]
async fn proxy_upgrade_non_websocket_refused() {
    let x = px().await;
    let (h10, h11) = (Version::HTTP_10, Version::HTTP_11);
    let cases: [(&str, &str, Version, &[&str], StatusCode); 11] = [
        ("GET", "h2c", h11, &["upgrade"], StatusCode::BAD_REQUEST),
        ("GET", "", h11, &["upgrade"], StatusCode::BAD_REQUEST),
        ("POST", "websocket", h11, &["upgrade"], StatusCode::BAD_REQUEST),
        ("GET", "websocket", h10, &["upgrade"], StatusCode::BAD_REQUEST),
        ("GET", "websocket", h11, &[], StatusCode::BAD_REQUEST),
        ("GET", "websocket", h11, &["keep-alive"], StatusCode::BAD_REQUEST),
        ("GET", "websocket", h11, &["x-upgrade, upgrades"], StatusCode::BAD_REQUEST),
        ("GET", "websocket", h11, &["upgrade"], StatusCode::OK),
        ("GET", "WebSocket", h11, &["Upgrade"], StatusCode::OK),
        ("GET", "websocket", h11, &["keep-alive , UPGRADE"], StatusCode::OK),
        ("GET", "websocket", h11, &["keep-alive", "x, upgrade"], StatusCode::OK),
    ];
    for (method, to, version, conn, want) in cases {
        let mut req = Request::builder().method(method).version(version).uri("/api/m/hello/ws").header("Upgrade", to);
        for c in conn {
            req = req.header("Connection", *c);
        }
        let r = x.send(req, "").await;
        assert_eq!(r.status(), want, "{method} {to:?} {version:?} {conn:?}");
        let b = r.into_body().collect().await.unwrap().to_bytes();
        let seen = std::mem::take(&mut *x.seen.lock().unwrap()).len();
        if want == StatusCode::OK {
            assert_eq!(seen, 1);
        } else {
            let v: Value = serde_json::from_slice(&b).unwrap();
            assert_eq!((v["code"].as_str(), seen), (Some("invalid_body"), 0));
        }
    }
    x.fin().await;
}

// Мутация: 101 клиенту при любом ответе модуля → красный.
#[tokio::test]
async fn proxy_upgrade_refusal_passes_status() {
    let x = px().await;
    let (addr, _conns, _accept) = listen(&x).await;
    let mut c = shake(&x, addr, "/api/m/hello/err409", &format!("http://{addr}"), b"").await;
    let h = head(&mut c).await;
    assert_eq!(h[0], "HTTP/1.1 409 Conflict");
    assert!(has(&h, "x-content-type-options: nosniff"), "{h:?}");
    assert!(!h.iter().any(|l| l.starts_with("upgrade:")), "{h:?}");
    reads(&mut c, r#"{"code":"version_mismatch","message":"m"}"#).await;
    x.fin().await;
}

// Мутация: `Upgrade` — мимо проверки состояния → запрос у фейка на сокете `slow`, красный.
#[tokio::test]
async fn proxy_upgrade_not_running_503() {
    let x = px().await;
    for name in ["slow", "bad"] {
        let req = Request::builder().uri(format!("/api/m/{name}/ws")).header("Connection", "upgrade").header("Upgrade", "websocket");
        assert_eq!(x.send(req, "").await.status(), StatusCode::SERVICE_UNAVAILABLE, "{name}");
    }
    assert!(x.seen.lock().unwrap().is_empty());
    x.fin().await;
}

// Мутация: без проверки источника в `guard::admit` → 200 от фейка, красный.
#[tokio::test]
async fn proxy_upgrade_foreign_origin_never_reaches_module() {
    let x = px().await;
    let (addr, _conns, _accept) = listen(&x).await;
    let mut c = shake(&x, addr, "/api/m/hello/ws", "http://127.0.0.1:1", b"").await;
    assert_eq!(head(&mut c).await[0], "HTTP/1.1 403 Forbidden");
    assert!(x.seen.lock().unwrap().is_empty());
    x.fin().await;
}

// Открытый туннель плавную остановку HTTP не держит и её переживает; кончается он концом сокета
// модуля — его процесс останавливают ядро и установщик. Мутация: туннель не закрывает клиента
// после конца модуля → красный.
#[tokio::test]
async fn proxy_upgrade_tunnel_outlives_http_and_ends_with_module() {
    let x = px().await;
    let (addr, conns, accept) = listen(&x).await;
    let (mut c, mut m, ..) = opened(&x, addr, "/api/m/hello/ws?cols=80").await;
    accept.abort();
    soon(conns.drain()).await;
    c.write_all(b"in").await.unwrap();
    reads(&mut m, "in").await;
    m.write_all(b"last").await.unwrap();
    drop(m);
    reads(&mut c, "last").await;
    ends(&mut c).await;
    x.fin().await;
}
