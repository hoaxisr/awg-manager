//! `/api/update` и раздел настроек `updates`.

use super::*;
use crate::update::rig::{NOW, Rig, index_of, rig};

const PUT: &str = "/api/settings/updates";

/// Ядро, у которого в индексе версия `999.0.0`, а в `awgm.conf` свой адрес; первая проверка прошла.
async fn updated() -> (Hx, Rig) {
    let mut r = rig(Some("http://h/x"), |_| index_of("999.0.0"));
    r.told("checked").await;
    let mut x = hx().await;
    x.app = router(App { updates: r.updates.clone(), ..test_app(&x.w, &x.d, x.t.clone(), Modules::fixed(Vec::new()), x.access.clone()) });
    (x, r)
}

// Формы ответов. Мутация: ручка не просит проверку → второго `checked` нет, красный.
#[tokio::test]
async fn update_view_and_check() {
    let (x, mut r) = updated().await;
    let want = json!({
        "current": crate::VERSION, "channel": null, "checking": false, "checkedAt": NOW,
        "latest": {"version": "999.0.0", "size": 7}
    });
    assert_eq!(x.call("GET", "/api/update", None).await, (StatusCode::OK, want));
    assert_eq!(x.call("POST", "/api/update/check", None).await, (StatusCode::ACCEPTED, json!({})));
    r.told("checked").await;
    r.updates.shutdown().await;
}

// Мутации: незнакомое поле принято; подсказок нет; раздела в `/api/settings` нет → красный.
#[tokio::test]
async fn update_channel_setting() {
    let (x, mut r) = updated().await;
    let conf = r.d.join("root/opt/etc/opkg/awgm.conf");
    let before = std::fs::read(&conf).unwrap();
    for b in [json!({}), json!({"channel": null}), json!({"channel": "develop"}), json!({"channel": "beta", "url": "http://h"})] {
        let (s, v) = x.call("PUT", PUT, Some(b)).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")), "{v}");
    }
    assert_eq!(std::fs::read(&conf).unwrap(), before);
    assert_eq!(x.call("GET", "/api/settings", None).await.1["updates"], json!({"channel": null}));
    assert_eq!(x.call("PUT", PUT, Some(json!({"channel": "beta"}))).await, (StatusCode::OK, json!({"channel": "beta"})));
    assert_eq!(r.told("checked").await, ["settings changed", "update settings", "update checking", "update checked"]);
    assert_eq!(x.call("GET", "/api/settings", None).await.1["updates"], json!({"channel": "beta"}));
    assert!(std::fs::read_to_string(&conf).unwrap().contains("/beta/"));
    r.updates.shutdown().await;
}
