//! `/api/update` и раздел настроек `updates`.

use super::*;
use crate::update::rig::{NOW, Rig, index_of, rig};
use crate::update::via_kit::{UP, lower, raise, up};

const PUT: &str = "/api/settings/updates";

/// Ядро, у которого в индексе версия `999.0.0`, а в `awgm.conf` свой адрес; первая проверка прошла.
async fn updated() -> (Hx, Rig) {
    let mut r = rig(Some("http://h/x"), |_| index_of("999.0.0")).await;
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
        "current": crate::VERSION, "channel": null, "via": null, "checking": false, "checkedAt": NOW,
        "latest": {"version": "999.0.0", "size": 7}
    });
    assert_eq!(x.call("GET", "/api/update", None).await, (StatusCode::OK, want));
    assert_eq!(x.call("POST", "/api/update/check", None).await, (StatusCode::ACCEPTED, json!({})));
    r.told("checked").await;
    r.updates.shutdown().await;
}

// Мутации: ручка не зовёт установку; незнакомое поле или пустое тело приняты; успех — 200 → красный.
#[tokio::test]
async fn update_install_press() {
    let (mut x, mut r) = updated().await;
    let a = test_app(&x.w, &x.d, x.t.clone(), Modules::fixed(Vec::new()), x.access.clone());
    let installer = crate::testutil::installer(&a, &x.w, &x.d, |_| None);
    x.app = router(App { updates: r.updates.clone(), installer: installer.clone(), ..a });
    const PRESS: &str = "/api/update/install";
    for b in [json!({}), json!({"version": 3}), json!({"version": "999.0.0", "force": true})] {
        let (s, v) = x.call("POST", PRESS, Some(b)).await;
        assert_eq!((s, &v["code"]), (StatusCode::BAD_REQUEST, &json!("invalid_body")));
    }
    let (s, v) = x.call("POST", PRESS, Some(json!({"version": "998.0.0"}))).await;
    assert_eq!((s, &v["code"], &v["details"]), (StatusCode::CONFLICT, &json!("stale"), &json!({"latest": "999.0.0"})));
    assert_eq!(x.call("POST", PRESS, Some(json!({"version": "999.0.0"}))).await, (StatusCode::ACCEPTED, json!({})));
    r.told("finished").await;
    assert_eq!(x.call("GET", "/api/update", None).await.1["lastResult"]["version"], "999.0.0");
    installer.shutdown().await;
    r.updates.shutdown().await;
}

// Мутации: незнакомое поле принято; поля нет — «прежнее»; подсказок нет; раздела в `/api/settings` нет → красный.
#[tokio::test]
async fn update_channel_setting() {
    let (x, mut r) = updated().await;
    let conf = r.d.join("root/opt/etc/opkg/awgm.conf");
    let before = std::fs::read(&conf).unwrap();
    for b in [json!({}), json!({"channel": "beta"}), json!({"via": null}), json!({"channel": "develop", "via": null}), json!({"channel": "beta", "via": "x"}), json!({"channel": "beta", "via": null, "url": "http://h"})] {
        let (s, v) = x.call("PUT", PUT, Some(b)).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")), "{v}");
    }
    assert_eq!(std::fs::read(&conf).unwrap(), before);
    assert_eq!(x.call("GET", "/api/settings", None).await.1["updates"], json!({"channel": null, "via": null}));
    let beta = json!({"channel": "beta", "via": null});
    assert_eq!(x.call("PUT", PUT, Some(beta.clone())).await, (StatusCode::OK, beta.clone()));
    assert_eq!(r.told("checked").await, ["settings changed", "update settings", "update checking", "update checked"]);
    assert_eq!(x.call("GET", "/api/settings", None).await.1["updates"], beta);
    assert!(std::fs::read_to_string(&conf).unwrap().contains("/beta/"));
    r.updates.shutdown().await;
}

// Q6. Формы с туннелем. Мутации: `channel: null` меняет адрес; незнакомый туннель принят или канал сменён раньше
// отказа; удалённый в `via` не даёт сменить канал; `viaDown` — прошлый → красный.
#[tokio::test]
async fn update_via_setting() {
    let (x, mut r) = updated().await;
    let conf = r.d.join("root/opt/etc/opkg/awgm.conf");
    let before = std::fs::read(&conf).unwrap();
    up(&r.w, &r.f).await;
    let (s, v) = x.call("PUT", PUT, Some(json!({"channel": "beta", "via": "t-zzzzzz"}))).await;
    assert_eq!((s, &v["code"], &v["message"]), (StatusCode::BAD_REQUEST, &json!("invalid_body"), &json!("settings.updates.via: такого туннеля нет")));
    let own = json!({"channel": null, "via": UP});
    assert_eq!(x.call("PUT", PUT, Some(own.clone())).await, (StatusCode::OK, own.clone()));
    assert_eq!(std::fs::read(&conf).unwrap(), before);
    assert_eq!(r.told("checked").await, ["settings changed", "update settings", "update checking", "update checked"]);
    assert_eq!(x.call("GET", "/api/settings", None).await.1["updates"], own);
    lower(&r.w, &r.f);
    let v = x.call("GET", "/api/update", None).await.1;
    assert_eq!((&v["via"], &v["viaDown"]), (&json!(UP), &json!("туннель «tun» не работает")));
    raise(&r.w, &r.f);
    assert_eq!(x.call("GET", "/api/update", None).await.1.get("viaDown"), None);
    crate::update::via_kit::delete(&r.w).await;
    let gone = json!({"channel": "beta", "via": UP});
    assert_eq!(x.call("PUT", PUT, Some(gone.clone())).await, (StatusCode::OK, gone));
    assert_eq!(x.call("GET", "/api/update", None).await.1["viaDown"], "туннель, выбранный для загрузок, удалён");
    r.updates.shutdown().await;
}
