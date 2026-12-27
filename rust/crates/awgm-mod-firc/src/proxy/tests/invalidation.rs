//! Инвалидация `firc.data` и молчание журнала.

use super::*;

// B18, B19. Мутация: `autolist/check` среди исключений / `strategies/parse` — исключение для
// любого метода или ни для какого → красный.
#[tokio::test]
async fn b18_invalidation_matrix() {
    let x = fx("invalidate", |req: AxumRequest| {
        let status = match req.uri().path() {
            "/api/v1/groups/g1/rules" => StatusCode::BAD_REQUEST,
            "/api/v1/tunnels/t-1" => StatusCode::INTERNAL_SERVER_ERROR,
            "/api/v1/groups/g1/unknown" => StatusCode::NOT_FOUND,
            _ => StatusCode::OK,
        };
        Response::builder().status(status).body(Body::empty()).unwrap()
    })
    .await;
    let proxy = Proxy::new(x.sock.clone());
    let calls: &[(&str, &str, bool)] = &[
        ("GET", "/api/m/firc/v1/groups", false),
        ("HEAD", "/api/m/firc/v1/tunnels", false),
        ("OPTIONS", "/api/m/firc/v1/system/settings", false),
        ("POST", "/api/m/firc/v1/tunnels/preview", false),
        ("POST", "/api/m/firc/v1/tunnels/probe", false),
        ("POST", "/api/m/firc/v1/strategies/parse", false),
        ("DELETE", "/api/m/firc/v1/strategies/parse", true),
        ("POST", "/api/m/firc/v1/strategy-check", false),
        ("DELETE", "/api/m/firc/v1/strategy-check?id=1", false),
        ("POST", "/api/m/firc/v1/strategies", true),
        ("PUT", "/api/m/firc/v1/strategy-files/quic.bin", true),
        ("POST", "/api/m/firc/v1/system/autolist/probe", true),
        ("POST", "/api/m/firc/v1/system/autolist/check", true),
        ("POST", "/api/m/firc/v1/system/config/save", true),
        ("PUT", "/api/m/firc/v1/groups/g1", true),
        ("POST", "/api/m/firc/v1/groups/g1/rules", true),
        ("DELETE", "/api/m/firc/v1/tunnels/t-1", true),
        ("POST", "/api/m/firc/v1/groups/g1/unknown", true),
    ];
    let mut expected = 0usize;
    for (method, path, mutates) in calls {
        let resp = proxy.handle(request(method, path, &[], "{}"), &x.core).await;
        let (status, _, body) = read_all(resp).await;
        assert!(status.is_success() || status.is_client_error() || status.is_server_error(), "{path}: {body:?}");
        if *mutates {
            expected += 1;
        }
        assert_eq!(invalidations(&x.fake).len(), expected, "{method} {path}");
    }
    assert_eq!(x.hits.lock().unwrap().len(), calls.len());
    assert!(invalidations(&x.fake)
        .iter()
        .all(|e| e == &json!({"resource": "firc.data", "reason": "v1"})));

    // Отказ до отправки — сокет недоступен — не инвалидирует.
    let (_dir, core, fake) = core_only("invalidate-down").await;
    let down = Proxy::new(PathBuf::from("/nonexistent/awgm-firc-proxy.sock"));
    let resp = down
        .handle(request("PUT", "/api/m/firc/v1/groups/g1", &[], "{}"), &core)
        .await;
    let (status, _, value) = read_json(resp).await;
    assert_eq!(
        (status, value["code"].as_str()),
        (StatusCode::BAD_GATEWAY, Some("firc.upstream_unavailable"))
    );
    assert!(invalidations(&fake).is_empty());
    assert!(fake.requests().is_empty());
}

/// Изменяющий запрос принят демоном целиком (тело `{}` — последним).
async fn accept_put(l: &UnixListener) -> UnixStream {
    let (mut s, _) = l.accept().await.unwrap();
    let mut got = Vec::new();
    while !got.ends_with(b"{}") {
        assert!(s.read_buf(&mut got).await.unwrap() > 0, "запрос оборван");
    }
    s
}

// B18: демон прочитал запрос и оборвал соединение — исход неизвестен, данные перечитать.
// Мутация: событие только после ответа → красный.
#[tokio::test]
async fn b18_connection_lost_after_request_invalidates() {
    let (dir, core, fake) = core_only("lost").await;
    let l = UnixListener::bind(dir.join("firc.sock")).unwrap();
    tokio::spawn(async move { drop(accept_put(&l).await) });
    let proxy = Proxy::new(dir.join("firc.sock"));
    let resp = proxy.handle(request("PUT", "/api/m/firc/v1/groups/g1", &[], "{}"), &core).await;
    let (status, _, value) = read_json(resp).await;
    assert_eq!((status, value["code"].as_str()), (StatusCode::BAD_GATEWAY, Some("firc.upstream_unavailable")));
    assert_eq!(invalidations(&fake), [json!({"resource": "firc.data", "reason": "v1"})]);
}

// B18: клиент бросил ожидание — запрос доведён до ответа, событие одно и после ответа.
// Мутации: запрос в самом обработчике; событие до отправки; событие дважды → красный.
#[tokio::test]
async fn b18_abandoned_request_invalidates_once_after_answer() {
    let (dir, core, fake) = core_only("abandoned").await;
    let l = UnixListener::bind(dir.join("firc.sock")).unwrap();
    let (tx, mut published) = mpsc::unbounded_channel();
    fake.on("POST", "/events", move |r| {
        let _ = tx.send(r.body["resource"].clone());
    });
    // Своё событие: к его приёму всё, что прокси сделал раньше, уже видно.
    let mark = Publish::Invalidate { resource: "firc.mark".to_owned(), reason: "test".to_owned() };
    let proxy = Proxy::new(dir.join("firc.sock"));
    let c = core.clone();
    let client = tokio::spawn(async move { proxy.handle(request("PUT", "/api/m/firc/v1/groups/g1", &[], "{}"), &c).await });
    let mut daemon = accept_put(&l).await;
    client.abort();
    assert!(client.await.unwrap_err().is_cancelled());
    core.publish(&mark).await.unwrap();
    assert_eq!(published.recv().await.unwrap(), "firc.mark", "событие раньше ответа демона");
    let read = daemon.try_read(&mut [0; 1]);
    assert!(read.as_ref().is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock), "прокси бросил демона: {read:?}");
    daemon.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").await.unwrap();
    assert_eq!(published.recv().await.unwrap(), "firc.data");
    for _ in 0..2 {
        core.publish(&mark).await.unwrap();
    }
    assert_eq!(invalidations(&fake).len(), 1);
}

#[tokio::test]
async fn b17_bodies_headers_and_secrets_are_not_logged() {
    let x = fx("logs", |_| {
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-daemon-secret", "RESPONSE-HEADER-SECRET")
            .body(Body::from(r#"{"token":"RESPONSE-SECRET-BODY"}"#))
            .expect("ответ")
    })
    .await;
    let proxy = Proxy::new(x.sock.clone());
    awgm_proto::log::take_lines();
    let resp = proxy
        .handle(
            request(
                "PUT",
                "/api/m/firc/v1/groups/g1",
                &[
                    ("cookie", "COOKIE-SECRET"),
                    ("authorization", "Bearer AUTH-SECRET"),
                    ("x-api-key", "HEADER-SECRET"),
                ],
                "BODY-SECRET",
            ),
            &x.core,
        )
        .await;
    let (status, headers, body) = read_all(resp).await;
    assert_eq!(status, StatusCode::OK);
    // Q2: ответ демона (включая секретные поля) сохраняется.
    assert_eq!(&body[..], br#"{"token":"RESPONSE-SECRET-BODY"}"#);
    assert_eq!(headers.get("x-daemon-secret").unwrap(), "RESPONSE-HEADER-SECRET");
    let logs = awgm_proto::log::take_lines().join("\n");
    for secret in [
        "COOKIE-SECRET",
        "AUTH-SECRET",
        "HEADER-SECRET",
        "BODY-SECRET",
        "RESPONSE-SECRET-BODY",
        "RESPONSE-HEADER-SECRET",
        "firc.data",
    ] {
        assert!(!logs.contains(secret), "в журнале {secret:?}: {logs}");
    }
}
