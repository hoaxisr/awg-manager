//! Раздел настроек `checks`: общий адрес проверки связи.

use super::*;
use crate::conn::tests::until;

const PATH: &str = "/api/settings/checks";

// Мутации: адрес не проверен; `{}` сбрасывает; негодный записан → красный.
#[tokio::test]
async fn check_url_refuses_bad() {
    let x = hx().await;
    let long = format!("http://a.example/{}", "x".repeat(2048));
    for url in ["https://a.example/", "ftp://a.example/", "http://[::1]/", "a b", &long] {
        let (s, v) = x.call("PUT", PATH, Some(json!({ "url": url }))).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")), "{url}");
        assert!(v["message"].as_str().unwrap().contains("settings.checks.url"), "{v}");
    }
    for b in [json!({}), json!({"url": "http://a.example/", "bogus": 1})] {
        assert_eq!(x.call("PUT", PATH, Some(b)).await.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(x.call("GET", "/api/settings", None).await.1["checks"], json!({ "url": DEFAULT_URL }));
}

// Новый адрес виден у туннеля сразу, берёт его следующая проба и «Связность»; свой адрес туннеля главнее.
// Мутации: адрес в пробе или в ответе — прежняя константа; без подсказки `tunnels` → красный.
#[tokio::test]
async fn check_url_applies_to_tunnels_without_own() {
    const URL: &str = "http://b.example/up";
    let (x, p) = probed(None).await;
    let own = async |target: &str| {
        let body = json!({"check": {"target": target}});
        let (s, v) = x.call("PUT", &format!("/api/tunnels/{UP}"), Some(body)).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    };
    own("").await;
    // Проба правки кончилась: пока она в полёте, внеочередную не начинают (B20).
    x.logged(2).await;
    x.t.sync().await;
    let mut sub = x.w.bus.subscribe(SubKind::Panel).unwrap();
    let (s, v) = x.call("PUT", PATH, Some(json!({"url": " b.example/up "}))).await;
    assert_eq!((s, v), (StatusCode::OK, json!({ "url": URL })));
    let mut told = Vec::new();
    while told.last().is_none_or(|r| r != "settings") {
        if let Event::Invalidated { resource, .. } = &*sub.recv().await.unwrap() {
            told.push(resource.as_str().to_owned());
        }
    }
    assert_eq!(told, ["tunnels", "module-tunnels", "settings"]);
    assert_eq!(x.check_of().await["target"], URL);
    let last = || p.runs().last().unwrap().1.target.clone();
    // Пробу ведёт своя задача: `sync` её не ждёт.
    x.run_check(json!({"id": UP})).await;
    until(|| (last() == URL).then_some(())).await;
    own("http://own.example/").await;
    until(|| (last() == "http://own.example/").then_some(())).await;
    assert_eq!(x.check_of().await["target"], "http://own.example/");
    x.call("POST", &format!("/api/tunnels/{UP}/test/connectivity"), None).await;
    assert_eq!(last(), URL);
    // Пустой — исходный.
    assert_eq!(x.call("PUT", PATH, Some(json!({"url": ""}))).await.1, json!({ "url": DEFAULT_URL }));
}
