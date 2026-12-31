//! Туннели модулей: список и переключатель за входом.

use super::*;
use crate::testutil::serve_module;

const PATH: &str = "/api/module-tunnels";

/// Туннель модуля `x-foo` в записях.
pub(super) const DE: &str = "x-foo:de-1";

impl Hx {
    /// Модуль `x-foo` показывает туннели; `Modules` — его.
    pub(super) fn guests(&mut self) -> Modules {
        let mut i = test_module(&self.d, "x-foo", "exec sleep 1000");
        let manifest = Arc::make_mut(&mut i.manifest);
        (manifest.contract, manifest.tunnels) = (Some(awgm_proto::CONTRACT), true);
        self.modules(vec![i])
    }

    pub(super) async fn record_guest(&self) {
        let record = json!({"name": "Германия", "kind": "WDTT"});
        let put = self.w.store.update(move |d| {
            d.guest_tunnels.insert(DE.parse()?, serde_json::from_value(record).unwrap());
            Ok::<_, String>(())
        });
        put.await.unwrap();
    }
}

// Мутации: маршрута нет; маршрут открыт; негодный id или тело — не в форме контракта.
#[tokio::test]
async fn module_tunnels_listed_and_switched() {
    let mut x = hx().await;
    let m = x.guests();
    let mut tap = x.w.bus.tap();
    until(&mut tap, &m, "x-foo", ModuleState::Starting).await;
    serve_module(&m, "x-foo", Router::new().route("/tunnels/{id}/enabled", post(|b: String| async move { (StatusCode::CONFLICT, b) })));
    m.ready(&"x-foo".parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
    assert_eq!(x.call("GET", PATH, None).await, (StatusCode::OK, json!([])));
    x.record_guest().await;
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

// Мутации: свои границы у туннеля модуля; `hold` принят; правка обнуляет остальные поля; без инвалидации; отказ записан.
#[tokio::test]
async fn module_tunnel_check_edited_like_core_one() {
    let mut x = hx().await;
    x.guests();
    x.record_guest().await;
    let own = format!("/api/tunnels/{}", x.create("tun", json!("auto")).await);
    let guest = format!("{PATH}/{DE}/check");
    for good in [json!({"intervalSec": 30}), json!({"target": " http://192.0.2.1/x ", "failThreshold": 5})] {
        let mut tap = x.w.bus.tap();
        assert_eq!(x.call("PUT", &guest, Some(good.clone())).await, (StatusCode::NO_CONTENT, Value::Null));
        assert_eq!(*tap.recv().await.unwrap(), Event::Invalidated { resource: Resource::ModuleTunnels.into(), reason: "check".into() });
        assert_eq!(x.call("PUT", &own, Some(json!({ "check": good }))).await.0, StatusCode::NO_CONTENT);
    }
    let ours = x.call("GET", &own, None).await.1["check"].take();
    assert_eq!((&ours["settings"]["intervalSec"], &ours["settings"]["failThreshold"]), (&json!(30), &json!(5)));
    let shown = async || x.call("GET", PATH, None).await.1[0]["check"].take();
    assert_eq!(shown().await, ours);

    for bad in [json!({"intervalSec": 5}), json!({"failThreshold": 11}), json!({"target": "https://example.com/"}), json!({"method": "warp"}), json!({"excludeColos": ["dme"]})] {
        let refused = x.call("PUT", &guest, Some(bad.clone())).await;
        assert_eq!((refused.0, &refused.1["code"]), (StatusCode::BAD_REQUEST, &json!("invalid_body")), "{bad}");
        assert_eq!(refused, x.call("PUT", &own, Some(json!({ "check": bad }))).await);
    }
    let (s, v) = x.call("PUT", &guest, Some(json!({"hold": true}))).await;
    assert_eq!((s, &v["message"]), (StatusCode::BAD_REQUEST, &json!("неверное значение: check.hold: «Убирать из политик доступа» — только у туннелей ядра")));
    assert_eq!(x.call("PUT", &guest, Some(json!({"interval": 30}))).await.0, StatusCode::BAD_REQUEST);
    for id in ["x-foo:nl", "x-bar:de-1", "t-abcdef", "-"] {
        assert_eq!(x.call("PUT", &format!("{PATH}/{id}/check"), Some(json!({}))).await.0, StatusCode::NOT_FOUND, "{id}");
    }
    assert_eq!(shown().await, ours);
}
