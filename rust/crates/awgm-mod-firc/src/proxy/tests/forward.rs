//! Маршруты, пересылка запроса и отказы до сокета.

use super::*;

#[test]
fn b15_route_classification_exact_lists() {
    let allowed = [
        ("GET", "/api/m/firc/v1/groups", "/api/v1/groups", false, false),
        ("POST", "/api/m/firc/v1/groups", "/api/v1/groups", true, false),
        ("PUT", "/api/m/firc/v1/groups/g1/rules/r1", "/api/v1/groups/g1/rules/r1", true, false),
        ("DELETE", "/api/m/firc/v1/tunnels/t-1", "/api/v1/tunnels/t-1", true, false),
        ("GET", "/api/m/firc/v1/system/settings", "/api/v1/system/settings", false, false),
        ("GET", "/api/m/firc/v1/system/dnsproxy", "/api/v1/system/dnsproxy", false, false),
        ("GET", "/api/m/firc/v1/system/hosts", "/api/v1/system/hosts", false, false),
        ("GET", "/api/m/firc/v1/system/pool", "/api/v1/system/pool", false, false),
        ("GET", "/api/m/firc/v1/system/policies", "/api/v1/system/policies", false, false),
        ("GET", "/api/m/firc/v1/system/resolvers", "/api/v1/system/resolvers", false, false),
        ("GET", "/api/m/firc/v1/system/netfilter", "/api/v1/system/netfilter", false, false),
        ("GET", "/api/m/firc/v1/system/autolist", "/api/v1/system/autolist", false, false),
        ("POST", "/api/m/firc/v1/system/autolist/probe", "/api/v1/system/autolist/probe", true, false),
        ("POST", "/api/m/firc/v1/system/autolist/check", "/api/v1/system/autolist/check", true, false),
        ("POST", "/api/m/firc/v1/system/autolist/candidates/example.com/add", "/api/v1/system/autolist/candidates/example.com/add", true, false),
        ("GET", "/api/m/firc/v1/strategies", "/api/v1/strategies", false, false),
        ("DELETE", "/api/m/firc/v1/strategies/my", "/api/v1/strategies/my", true, false),
        ("POST", "/api/m/firc/v1/strategies/parse", "/api/v1/strategies/parse", false, false),
        ("DELETE", "/api/m/firc/v1/strategies/parse", "/api/v1/strategies/parse", true, false),
        ("POST", "/api/m/firc/v1/strategy-check", "/api/v1/strategy-check", false, false),
        ("DELETE", "/api/m/firc/v1/strategy-check", "/api/v1/strategy-check", false, false),
        ("GET", "/api/m/firc/v1/strategy-files", "/api/v1/strategy-files", false, false),
        ("PUT", "/api/m/firc/v1/strategy-files/quic.bin", "/api/v1/strategy-files/quic.bin", true, false),
        ("GET", "/api/m/firc/v1/strategy-finds", "/api/v1/strategy-finds", false, false),
        ("GET", "/api/m/firc/v1/system/dnsstats", "/api/v1/system/dnsstats", false, false),
        ("POST", "/api/m/firc/v1/system/capture", "/api/v1/system/capture", true, false),
        ("GET", "/api/m/firc/v1/system/interfaces", "/api/v1/system/interfaces", false, false),
        ("POST", "/api/m/firc/v1/system/config/save", "/api/v1/system/config/save", true, false),
        ("GET", "/api/m/firc/v1/system/events", "/api/v1/system/events", false, false),
        ("GET", "/api/m/firc/v1/tunnels/preview", "/api/v1/tunnels/preview", false, false),
        ("POST", "/api/m/firc/v1/tunnels/preview", "/api/v1/tunnels/preview", false, false),
        ("POST", "/api/m/firc/v1/tunnels/probe", "/api/v1/tunnels/probe", false, false),
        ("GET", "/api/m/firc/v1/groups/g1/sync/events", "/api/v1/groups/g1/sync/events", false, true),
    ];
    for (method, raw, upstream, mutating, sse) in allowed {
        let route = classify(raw, method).unwrap_or_else(|e| panic!("{method} {raw}: {e:?}"));
        assert_eq!(
            route,
            Route { upstream_path: upstream.to_owned(), mutating, sse },
            "{method} {raw}"
        );
    }
    for raw in [
        "/api/m/firc/v1",
        "/api/m/firc/v1/",
        "/api/m/firc/v1x",
        "/api/m/firc/v1/groups/../status",
        "/api/m/firc/v1/groups/%2e%2e/x",
        "/api/m/firc/v1/groups%2f..%2fx",
        "/api/m/firc/v1/a%5cb",
        "/api/m/firc/v1/a%00b",
        "/api/m/firc/v1/groups//x",
        "/api/m/firc/v1/groups/./x",
        "/api/m/firc/v1/groups/",
        "/api/m/firc/v1/a%zz",
        "/api/m/firc/v1/a\\b",
        "/api/m/firc/v1/groups%252e%252e/x",
        "/api/m/firc/v1/groups%3fx",
        "/api/m/firc/v1/groups%23x",
    ] {
        assert_eq!(classify(raw, "GET"), Err(RouteError::InvalidPath), "{raw}");
    }
    for raw in [
        "/api/m/firc/v1/auth",
        "/api/m/firc/v1/auth/login",
        "/api/m/firc/v1/system/restart",
        "/api/m/firc/v1/system/update",
        "/api/m/firc/v1/system/update/check",
        "/api/m/firc/v1/system/update/install",
        "/api/m/firc/v1/system/hooks",
        "/api/m/firc/v1/system/hooks/iflayer",
        "/api/m/firc/v1/system/hooks/netfilterd",
    ] {
        assert_eq!(classify(raw, "POST"), Err(RouteError::Forbidden), "{raw}");
    }
    for raw in [
        "/api/m/firc/v1/metrics",
        "/api/m/firc/v1/strategiesx",
        "/api/m/firc/v1/strategy-check/x",
        "/api/m/firc/v1/strategy-finds/x",
        "/api/m/firc/v1/strategy-filesx",
        "/api/m/firc/v1/groupsfoo",
        "/api/m/firc/v1/tunnelsx",
        "/api/m/firc/v1/system/settings/extra",
        "/api/m/firc/v1/system/hosts/x",
        "/api/m/firc/v1/system/capture/x",
        "/api/m/firc/v1/system/capturex",
    ] {
        assert_eq!(classify(raw, "GET"), Err(RouteError::NotFound), "{raw}");
    }
}

#[tokio::test]
async fn b15_proxy_forwards_request_and_keeps_daemon_status() {
    let x = fx("forward", |_| {
        Response::builder()
            .status(StatusCode::UNPROCESSABLE_ENTITY)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-daemon", "yes")
            .header("set-cookie", "fircsid=1; Path=/")
            .header("connection", "x-hop")
            .header("x-hop", "hidden")
            .body(Body::from(r#"{"error":"daemon says no"}"#))
            .expect("ответ фейка")
    })
    .await;
    let proxy = Proxy::new(x.sock.clone());
    let resp = proxy
        .handle(
            request(
                "PATCH",
                "/api/m/firc/v1/groups/g1/list/rules?x=1&y=%2f",
                &[
                    ("x-test", "abc"),
                    ("cookie", "session=panel-secret"),
                    ("authorization", "Bearer panel-key"),
                    ("awgm-core-version", "1"),
                    ("awgm-module", "firc"),
                    ("connection", "x-remove"),
                    ("x-remove", "secret"),
                ],
                r#"{"a":1,"s":"тело"}"#,
            ),
            &x.core,
        )
        .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(resp.headers().get("x-daemon").unwrap(), "yes");
    assert!(resp.headers().get("set-cookie").is_none());
    assert!(resp.headers().get("x-hop").is_none());
    assert!(resp.headers().get("connection").is_none());
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], br#"{"code":"firc.daemon","message":"daemon says no"}"#);
    let hits = x.hits.lock().unwrap().clone();
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.method, "PATCH");
    assert_eq!(hit.path, "/api/v1/groups/g1/list/rules");
    assert_eq!(hit.query.as_deref(), Some("x=1&y=%2f"));
    assert_eq!(&hit.body[..], r#"{"a":1,"s":"тело"}"#.as_bytes());
    assert_eq!(hit.headers.get("x-test").unwrap(), "abc");
    assert_eq!(hit.headers.get("host").unwrap(), "unix");
    for gone in ["cookie", "authorization", "awgm-core-version", "awgm-module", "x-remove"] {
        assert!(hit.headers.get(gone).is_none(), "{gone}: {:?}", hit.headers);
    }
    assert_eq!(invalidations(&x.fake).len(), 1);
    let event = &invalidations(&x.fake)[0];
    assert_eq!(event, &json!({"resource": "firc.data", "reason": "v1"}));
    assert!(!String::from_utf8_lossy(&body).contains("panel-secret"));
}

#[tokio::test]
async fn b16_forbidden_and_traversal_paths_never_reach_daemon() {
    let x = fx("reject", |_| Response::builder().status(StatusCode::OK).body(Body::empty()).unwrap()).await;
    let proxy = Proxy::new(x.sock.clone());
    let cases = [
        ("/api/m/firc/v1/groups/../status", "GET", 400, "firc.invalid_path"),
        ("/api/m/firc/v1/groups/%2e%2e/x", "GET", 400, "firc.invalid_path"),
        ("/api/m/firc/v1/groups%2f..%2fx", "GET", 400, "firc.invalid_path"),
        ("/api/m/firc/v1/a%5cb", "GET", 400, "firc.invalid_path"),
        ("/api/m/firc/v1/a%00b", "GET", 400, "firc.invalid_path"),
        ("/api/m/firc/v1x", "GET", 400, "firc.invalid_path"),
        ("/api/m/firc/v1", "GET", 400, "firc.invalid_path"),
        ("/api/m/firc/v1/auth", "GET", 403, "firc.route_forbidden"),
        ("/api/m/firc/v1/auth/login", "POST", 403, "firc.route_forbidden"),
        ("/api/m/firc/v1/system/restart", "POST", 403, "firc.route_forbidden"),
        ("/api/m/firc/v1/system/update", "GET", 403, "firc.route_forbidden"),
        ("/api/m/firc/v1/system/update/check", "POST", 403, "firc.route_forbidden"),
        ("/api/m/firc/v1/system/update/install", "POST", 403, "firc.route_forbidden"),
        ("/api/m/firc/v1/system/hooks/iflayer", "POST", 403, "firc.route_forbidden"),
        ("/api/m/firc/v1/system/hooks/netfilterd", "POST", 403, "firc.route_forbidden"),
        ("/api/m/firc/v1/metrics", "GET", 404, "firc.route_not_found"),
        ("/api/m/firc/v1/groupsfoo", "POST", 404, "firc.route_not_found"),
        ("/api/m/firc/v1/system/settings/extra", "PUT", 404, "firc.route_not_found"),
    ];
    for (path, method, want_status, want_code) in cases {
        let resp = proxy.handle(request(method, path, &[], "SECRET-BODY"), &x.core).await;
        let (status, _, value) = read_json(resp).await;
        assert_eq!(
            (status.as_u16(), value["code"].as_str()),
            (want_status, Some(want_code)),
            "{method} {path}: {value}"
        );
        assert!(!value.to_string().contains("SECRET-BODY"));
    }
    assert!(x.hits.lock().unwrap().is_empty(), "ни один запрещённый путь не дошёл до сокета");
    assert!(invalidations(&x.fake).is_empty());
}

#[tokio::test]
async fn b15_upgrade_is_refused_before_socket() {
    let x = fx("upgrade", |_| Response::builder().status(StatusCode::OK).body(Body::empty()).unwrap()).await;
    let proxy = Proxy::new(x.sock.clone());
    let resp = proxy
        .handle(
            request("GET", "/api/m/firc/v1/groups", &[("upgrade", "websocket"), ("connection", "upgrade")], ""),
            &x.core,
        )
        .await;
    let (status, _, value) = read_json(resp).await;
    assert_eq!((status, value["code"].as_str()), (StatusCode::BAD_REQUEST, Some("firc.upgrade_unsupported")));
    assert!(x.hits.lock().unwrap().is_empty());
    assert!(invalidations(&x.fake).is_empty());
}
