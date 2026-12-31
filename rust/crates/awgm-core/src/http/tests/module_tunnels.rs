//! Туннели модулей: список и переключатель за входом.

use super::*;
use crate::testutil::serve_module;

const PATH: &str = "/api/module-tunnels";

// Мутации: маршрута нет; маршрут открыт; негодный id или тело — не в форме контракта.
#[tokio::test]
async fn module_tunnels_listed_and_switched() {
    let mut x = hx().await;
    let mut i = test_module(&x.d, "x-foo", "exec sleep 1000");
    let manifest = Arc::make_mut(&mut i.manifest);
    (manifest.contract, manifest.tunnels) = (Some(awgm_proto::CONTRACT), true);
    let m = x.modules(vec![i]);
    let mut tap = x.w.bus.tap();
    until(&mut tap, &m, "x-foo", ModuleState::Starting).await;
    serve_module(&m, "x-foo", Router::new().route("/tunnels/{id}/enabled", post(|b: String| async move { (StatusCode::CONFLICT, b) })));
    m.ready(&"x-foo".parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
    assert_eq!(x.call("GET", PATH, None).await, (StatusCode::OK, json!([])));
    let record = json!({"name": "Германия", "kind": "WDTT"});
    x.w.store
        .update(move |d| {
            d.guest_tunnels.insert("x-foo:de-1".parse()?, serde_json::from_value(record).unwrap());
            Ok::<_, String>(())
        })
        .await
        .unwrap();
    let (s, v) = x.call("GET", PATH, None).await;
    assert_eq!((s, &v[0]["id"], &v[0]["state"]), (StatusCode::OK, &json!("x-foo:de-1"), &json!("unknown")));

    let switch = |id: &str| format!("{PATH}/{id}/enabled");
    let body = json!({"enabled": true});
    assert_eq!(x.call("POST", &switch("x-foo:de-1"), Some(body.clone())).await, (StatusCode::CONFLICT, body.clone()));
    for id in ["x-foo:nl", "t-abcdef", "-"] {
        let (s, v) = x.call("POST", &switch(id), Some(body.clone())).await;
        assert_eq!((s, &v["code"]), (StatusCode::NOT_FOUND, &json!("not_found")), "{id}");
    }
    let (s, v) = x.call("POST", &switch("x-foo:de-1"), Some(json!({"on": true}))).await;
    assert_eq!((s, &v["code"]), (StatusCode::BAD_REQUEST, &json!("invalid_body")));

    assert_eq!(x.admitted("GET", PATH, ("cookie", "")).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(x.admitted("POST", &switch("x-foo:de-1"), ("cookie", "")).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(x.admitted("GET", PATH, ("cookie", &x.login())).await.status(), StatusCode::OK);
}
