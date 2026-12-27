//! Тесты проксирования запросов, ответов и SSE.

use super::*;

// Мутация: модулю путь без префикса `/api/m/hello` → путь у модуля другой, красный.
#[tokio::test]
async fn proxy_forwards_path_query_method_body_unchanged() {
    let x = px().await;
    let r = x.send(Request::builder().method("PUT").uri("/api/m/hello/note?x=1"), "тело\u{0}байты").await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers().get("x-mod").map(|v| v.as_bytes()), Some(&b"1"[..]));
    assert!(r.headers().get("connection").is_none(), "{:?}", r.headers());
    let b = r.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&b[..], b"<script>alert(1)</script>");
    let seen = x.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    let (m, uri, _, body) = &seen[0];
    assert_eq!((m.as_str(), uri.as_str(), &body[..]), ("PUT", "/api/m/hello/note?x=1", "тело\u{0}байты".as_bytes()));
    x.fin().await;
}

// Ответ модуля на origin панели: куки не ставятся, HTML не исполняется; hop-by-hop и
// названные в `Connection` — сняты. Мутация: не снимать `Set-Cookie` / без `nosniff` /
// без CSP / без разбора `Connection` / не снимать `access-control-*` → красный.
#[tokio::test]
async fn proxy_response_cannot_act_on_panel_origin() {
    let x = px().await;
    let r = x.send(Request::builder().uri("/api/m/hello/page"), "").await;
    assert_eq!(r.status(), StatusCode::OK);
    let h = r.headers();
    for gone in ["set-cookie", "x-hop", "keep-alive", "connection", "access-control-allow-origin", "access-control-allow-credentials"] {
        assert!(h.get(gone).is_none(), "{gone}: {h:?}");
    }
    assert_eq!(h.get("content-type").unwrap(), "text/html");
    assert_eq!(h.get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(h.get_all("content-security-policy").iter().collect::<Vec<_>>(), ["sandbox"]);
    x.fin().await;
}

// Мутация: без разбора `Connection` → `x-secret` у модуля; без списка hop-by-hop →
// `keep-alive`/`te`/`proxy-authorization` у модуля; снимать и названный `Host`. Красный.
#[tokio::test]
async fn proxy_strips_request_hop_by_hop() {
    let x = px().await;
    let req = Request::builder()
        .uri("/api/m/hello/x")
        .header("Host", "192.168.1.1")
        .header("Connection", "keep-alive, X-Secret, Host")
        .header("X-Secret", "1")
        .header("Keep-Alive", "timeout=5")
        .header("TE", "trailers")
        .header("Proxy-Authorization", "Basic eDp5")
        .header("X-Custom", "1");
    assert_eq!(x.send(req, "").await.status(), StatusCode::OK);
    let h = x.seen.lock().unwrap()[0].2.clone();
    for gone in ["connection", "x-secret", "keep-alive", "te", "proxy-authorization"] {
        assert!(h.get(gone).is_none(), "{gone}: {h:?}");
    }
    assert_eq!(h.get("x-custom").unwrap(), "1");
    assert_eq!(h.get("host").unwrap(), "192.168.1.1");
    x.fin().await;
}

// ADR-0024 п.4: `Authorization` публичного пути — модуля. Мутации: срезать и здесь; не срезать `Cookie`
// (в допуске и в прокси) → красный.
#[tokio::test]
async fn proxy_public_keeps_authorization_strips_cookie() {
    let x = px().await;
    let stack = guarded(x.app.clone(), x.auth.clone(), x.m.clone());
    let peer = Peer { remote: "192.168.1.5:40000".parse().unwrap(), local: "192.168.1.1:80".parse().unwrap() };
    for (path, authorization) in [("/api/m/hello/pub/rpc", Some("Bearer module")), ("/api/m/hello/x", None)] {
        let req = Request::builder()
            .uri(path)
            .header("Host", "192.168.1.1")
            .header("Cookie", format!("{COOKIE}={}", x.token))
            .header("Authorization", "Bearer module")
            .extension(axum::extract::ConnectInfo(peer));
        assert_eq!(stack.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap().status(), StatusCode::OK, "{path}");
        let h = x.seen.lock().unwrap().pop().unwrap().2;
        assert_eq!(h.get("authorization").map(|v| v.to_str().unwrap()), authorization, "{path}");
        assert!(h.get("cookie").is_none(), "{path}: {h:?}");
    }
    x.fin().await;
}

// Мутация: не срезать `Authorization` → он у модуля, красный.
#[tokio::test]
async fn proxy_strips_auth_headers_and_sets_core_version() {
    let x = px().await;
    let req = Request::builder()
        .uri("/api/m/hello/x")
        .header("Cookie", "sid=1")
        .header("Authorization", "Basic eDp5")
        .header("Awgm-Core-Version", "9")
        .header("Awgm-Module", "x")
        .header("X-Custom", "1");
    assert_eq!(x.send(req, "").await.status(), StatusCode::OK);
    let h = x.seen.lock().unwrap()[0].2.clone();
    for gone in ["cookie", "authorization", "awgm-module"] {
        assert!(h.get(gone).is_none(), "{gone}: {h:?}");
    }
    assert_eq!(h.get_all("awgm-core-version").iter().collect::<Vec<_>>(), [crate::VERSION]);
    assert_eq!(h.get("x-custom").unwrap(), "1");
    x.fin().await;
}

// Мутация: без проверки состояния → запрос дошёл до фейка на сокете `slow`, красный.
#[tokio::test]
async fn proxy_503_before_ready_and_when_failed() {
    let x = px().await;
    for (name, state) in [("slow", "starting"), ("bad", "failed")] {
        let (s, v) = x.call("GET", &format!("/api/m/{name}/x")).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("module_unavailable")), "{v}");
        assert_eq!(v["details"]["state"], state, "{v}");
    }
    let (s, v) = x.call("GET", "/api/m/nope/x").await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")), "{v}");
    let (s, _) = x.call("GET", "/api/m/nope").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(x.seen.lock().unwrap().is_empty());
    x.fin().await;
}

#[tokio::test]
async fn proxy_module_error_passes_through() {
    let x = px().await;
    for (path, status, code) in [("err409", StatusCode::CONFLICT, "version_mismatch"), ("err400", StatusCode::BAD_REQUEST, "hello.note_too_long")] {
        let (s, v) = x.call("POST", &format!("/api/m/hello/{path}")).await;
        assert_eq!((s, v["code"].as_str()), (status, Some(code)), "{v}");
    }
    x.fin().await;
}

// F16: модуль держит поток до `go` — первое событие читается до конца ответа. Мутация:
// собрать тело (`collect`) перед ответом → чтение первого события ждёт вечно (тест висит).
#[tokio::test]
async fn proxy_sse_streams_before_end() {
    let x = px().await;
    let (go_tx, go) = oneshot::channel();
    let (closed, _closed_rx) = oneshot::channel();
    *x.sse.lock().unwrap() = Some((go, closed));
    let r = x.send(Request::builder().uri("/api/m/hello/sse"), "").await;
    assert_eq!(r.status(), StatusCode::OK);
    let (mut body, mut buf) = (r.into_body(), Vec::new());
    assert_eq!(frame(&mut body, &mut buf).await, "event: hello.s\ndata: {\"step\":1}\n\n");
    go_tx.send(()).unwrap();
    assert_eq!(frame(&mut body, &mut buf).await, "event: hello.s\ndata: {\"step\":2}\n\n");
    assert!(body.frame().await.is_none());
    x.fin().await;
}

// Review Focus 6. Мутация: тело ответа модуля перекачивается отдельной задачей без отмены
// → обрыв клиента до модуля не доходит, признак закрытия не приходит (тест висит).
#[tokio::test]
async fn proxy_sse_client_drop_closes_upstream() {
    let x = px().await;
    let (_go_tx, go) = oneshot::channel();
    let (closed, closed_rx) = oneshot::channel();
    *x.sse.lock().unwrap() = Some((go, closed));
    let r = x.send(Request::builder().uri("/api/m/hello/sse"), "").await;
    let (mut body, mut buf) = (r.into_body(), Vec::new());
    frame(&mut body, &mut buf).await;
    drop(body);
    closed_rx.await.expect("модуль не увидел закрытия");
    x.fin().await;
}

#[tokio::test]
async fn proxy_socket_gone_is_503() {
    let x = px().await;
    std::fs::remove_file(x.m.sock("hello").unwrap()).unwrap();
    let (s, v) = x.call("GET", "/api/m/hello/x").await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("module_unavailable")), "{v}");
    assert_eq!(v["details"]["state"], "running", "{v}");
    x.fin().await;
}

// Мутация: не ставить `Transfer-Encoding` → тела у модуля нет, красный.
#[tokio::test]
async fn proxy_forwards_chunked_body_of_get() {
    let x = px().await;
    let (addr, _conns, _accept) = listen(&x).await;
    for method in ["GET", "HEAD"] {
        let mut c = TcpStream::connect(addr).await.unwrap();
        let req = format!("{method} /api/m/hello/x HTTP/1.1\r\nHost: {addr}\r\nCookie: {COOKIE}={}\r\nTransfer-Encoding: chunked\r\n\r\n3\r\none\r\n0\r\n\r\n", x.token);
        c.write_all(req.as_bytes()).await.unwrap();
        assert_eq!(head(&mut c).await[0], "HTTP/1.1 200 OK");
        let (m, _, _, body) = x.seen.lock().unwrap().pop().unwrap();
        assert_eq!((m.as_str(), &body[..]), (method, &b"one"[..]));
    }
    x.fin().await;
}
