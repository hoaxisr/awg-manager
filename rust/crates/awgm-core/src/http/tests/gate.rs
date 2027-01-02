//! Тесты приёма запросов: удержание на старте, предел тела, открытые ручки.

use super::*;

#[tokio::test]
async fn health_returns_version() {
    let x = hx().await;
    let (s, v) = x.call("GET", "/api/health", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["version"], crate::VERSION);
    assert_eq!(v["ready"], true);
}

// Мутация: экстрактор `Bytes` вместо `Raw` → 413 текстом, не JSON, красный.
#[tokio::test]
async fn http_body_over_limit_is_contract_413() {
    let x = hx().await;
    let big = " ".repeat(BODY_MAX + 1);
    for (m, p) in [("POST", "/api/tunnels"), ("PUT", "/api/tunnels/t-aaaaaa")] {
        let (s, text) = x.raw(m, p, &big).await;
        let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{m} {p}: {e}: {text}"));
        assert_eq!((s, v["code"].as_str()), (StatusCode::PAYLOAD_TOO_LARGE, Some("body_too_large")), "{m} {p}");
        assert!(v["message"].as_str().unwrap().contains("2097152 байт"), "{v}");
    }
}

// R001. Мутации: `ready` всегда `true` или полный API без шлюза; правило `Host` — после 503 или и на `health`;
// допуска нет → красный.
#[tokio::test]
async fn http_gate_health_during_start() {
    let x = hx().await;
    let (gated, gate) = gated(Default::default());
    let peer = Peer { remote: "192.168.1.5:40000".parse().unwrap(), local: "192.168.1.1:80".parse().unwrap() };
    let auth = access(&x.w, &x.d).auth;
    let who = Who { login: "admin".into(), method: Method::Router };
    let cookie = format!("{COOKIE}={}", auth.sessions.create(who, None));
    let from = |host: &'static str, path: &'static str, cookie: &str| {
        let r = gated.clone();
        let q = Request::builder().uri(path).header("host", host).header("cookie", cookie).extension(ConnectInfo(peer));
        let q = q.body(Body::empty()).unwrap();
        async move {
            let resp = r.oneshot(q).await.unwrap();
            let s = resp.status();
            let b = resp.into_body().collect().await.unwrap().to_bytes();
            (s, serde_json::from_slice::<Value>(&b).unwrap())
        }
    };
    let call = |path| from("192.168.1.1", path, &cookie);
    let (s, v) = call("/api/health").await;
    assert_eq!((s, &v["ready"], &v["version"]), (StatusCode::OK, &json!(false), &json!(crate::VERSION)));
    // Правилу `Host` не подчиняется.
    assert_eq!(from("evil.example", "/api/health", "").await, (StatusCode::OK, json!({"version": crate::VERSION, "ready": false})));
    let (s, v) = call("/api/tunnels").await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("unavailable")), "{v}");
    let (s, v) = from("evil.example", "/api/tunnels", &cookie).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "{v}");
    gate.open(x.app.clone(), auth, Modules::fixed(Vec::new()));
    assert_eq!(call("/api/health").await.1["ready"], true);
    let (s, v) = call("/api/tunnels").await;
    assert_eq!((s, v), (StatusCode::OK, json!([])));
    for path in ["/api/tunnels", "/api/nope"] {
        let (s, v) = from("192.168.1.1", path, "").await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("auth_required")), "{path}: {v}");
    }
}

// B3, B9, В7. Мутации: статика — за шлюзом или под правилом `Host`; модули — не из реестра после `open` → красный.
#[tokio::test]
async fn gate_serves_ui_before_open() {
    let x = hx().await;
    let (app, gate) = x.gate();
    let ask = async |host, path| said(app.clone().oneshot(lan("GET", host, path, "")).await.unwrap()).await;
    let is = |s: u16, t: &str| (s, t.to_owned());
    let page = format!("/_x/aa/{}/index.js", crate::VERSION);
    for host in ["192.168.1.1", "evil.example"] {
        assert_eq!(ask(host, "/").await, is(200, "INDEX"), "{host}");
        assert_eq!(ask(host, "/tunnels").await, is(200, "INDEX"), "{host}");
    }
    assert_eq!(ask("192.168.1.1", "/api/tunnels").await, is(503, "unavailable"));
    assert_eq!(ask("192.168.1.1", &page).await, is(404, "not_found"));
    let aa = test_module(&x.d.join("mods"), "aa", "exit 0");
    gate.open(x.app.clone(), x.access.auth.clone(), Modules::fixed(vec![(aa, None)]));
    assert_eq!(ask("evil.example", "/").await, is(200, "INDEX"));
    assert_eq!(ask("evil.example", "/api/tunnels").await, is(403, "forbidden"));
    assert_eq!(ask("192.168.1.1", &page).await, is(200, "AA"));
}

// B2, api B13. Мутации: без проверки (GET — 200 `index.html`, POST — 405); только GET; `starts_with("/mcp")`
// без границы сегмента → красный.
#[tokio::test]
async fn mcp_and_well_known_are_json_404() {
    let x = hx().await;
    let (app, gate) = x.gate();
    let ask = async |method, path| said(app.clone().oneshot(lan(method, "evil.example", path, "")).await.unwrap()).await;
    for open in [false, true] {
        if open {
            gate.open(x.app.clone(), x.access.auth.clone(), Modules::fixed(Vec::new()));
        }
        for path in ["/mcp", "/mcp/", "/mcp/x", "/.well-known/x"] {
            for method in ["GET", "POST", "DELETE"] {
                assert_eq!(ask(method, path).await, (404, "not_found".to_owned()), "{method} {path} {open}");
            }
        }
        assert_eq!(ask("GET", "/mcpx").await, (200, "INDEX".to_owned()));
    }
}

// B3. Каждая ручка — из текста `router`. Мутации: `admit` не вызван; ручка мимо `/api/` (сравнение по
// `/api/m/`) → красный; у похожих путей — регистр или `%2f` приведены до сравнения → красный.
#[tokio::test]
async fn ui_open_api_closed() {
    let x = hx().await;
    let (app, gate) = x.gate();
    gate.open(x.app.clone(), x.access.auth.clone(), Modules::fixed(Vec::new()));
    let ask = async |method, path, cookie| said(app.clone().oneshot(lan(method, "192.168.1.1", path, cookie)).await.unwrap()).await;
    let is = |s: u16, t: &str| (s, t.to_owned());
    for (path, text) in [("/", "INDEX"), ("/_app/x", "X"), ("/favicon.svg", "ICON")] {
        assert_eq!(ask("GET", path, "").await, is(200, text), "{path}");
    }
    let src = crate::testutil::prod_sources().into_iter().find(|(f, _)| f == "http.rs").unwrap().1;
    let routes: Vec<&str> = src.split("pub fn router(").nth(1).unwrap().split(".with_state").next().unwrap()
        .split(".route(\"").skip(1).map(|r| r.split('"').next().unwrap()).collect();
    assert!(routes.len() > 30 && routes.contains(&"/api/m/{name}/{*rest}"), "{routes:?}");
    let open = [("GET", "/api/health"), ("HEAD", "/api/health"), ("GET", "/api/auth/status"), ("POST", "/api/auth/login"), ("POST", "/api/auth/logout"), ("POST", "/api/listen/confirm")];
    for path in routes.into_iter().chain(["/api", "/api/", "/api/%74unnels", "/api//tunnels"]) {
        for method in ["GET", "HEAD", "POST", "PUT", "DELETE"] {
            if !open.contains(&(method, path)) {
                assert_eq!(ask(method, path, "").await.0, 401, "{method} {path}");
            }
        }
    }
    // Похожий путь — не ручка и для вошедшего.
    let cookie = x.login();
    assert_eq!(ask("GET", "/api/tunnels", &cookie).await, is(200, "[]"));
    for (path, want) in [
        ("/api%2ftunnels", is(200, "INDEX")),
        ("/%61pi/tunnels", is(200, "INDEX")),
        ("/API/tunnels", is(200, "INDEX")),
        ("/apis/tunnels", is(200, "INDEX")),
        ("//api/tunnels", is(404, "not_found")),
        ("/./api/tunnels", is(404, "not_found")),
    ] {
        assert_eq!(ask("GET", path, &cookie).await, want, "{path}");
        assert_eq!(ask("POST", path, &cookie).await, is(405, "method_not_allowed"), "{path}");
    }
}

#[tokio::test]
async fn http_unknown_api_path_is_json_404() {
    let x = hx().await;
    let (s, v) = x.call("GET", "/api/nope", None).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
}

// ADR-0008: и 405 — в едином формате. Мутация: без `method_not_allowed_fallback` →
// пустое тело, красный.
#[tokio::test]
async fn http_wrong_method_is_json_405() {
    let x = hx().await;
    let (s, text) = x.raw("PATCH", "/api/tunnels", "").await;
    assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text:?}"));
    assert_eq!(v["code"], "method_not_allowed");
}
