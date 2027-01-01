//! Общие туннели и ответы ядра и Cloudflare.

use super::*;

pub(super) fn tunnel_json(id: &str, name: &str, endpoint: &str, created_by: Option<&str>) -> Value {
    let _ = id
        .parse::<TunnelId>()
        .unwrap_or_else(|e| panic!("невалидный TunnelId в фикстуре: {e}"));
    let mut t: Value =
        serde_json::from_str(include_str!("../../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["id"] = json!(id);
    t["name"] = json!(name);
    t["backend"] = json!("kernel");
    t["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
    t["peer"]["endpoint"] = json!(endpoint);
    t["interface"]["addresses"] = json!(["172.16.0.2/32"]);
    if let Some(by) = created_by {
        t["createdBy"] = json!(by);
    } else if let Some(obj) = t.as_object_mut() {
        obj.remove("createdBy");
    }
    set_check(&mut t, "ok", None);
    t["check"]["settings"]["excludeColos"] = json!(["DME", "LED"]);
    t
}

/// Состояние проверки туннеля в ядре; `cause` — у провала.
pub(super) fn set_check(t: &mut Value, state: &str, cause: Option<&str>) {
    let settings = t["check"]["settings"].clone();
    t["check"] = json!({
        "settings": settings,
        "state": state,
        "fails": if state == "down" { 3 } else { 0 },
        "target": "http://cp.cloudflare.com/cdn-cgi/trace",
        "last": {"at": 1_797_800_000, "ok": cause.is_none()},
    });
    if let Some(cause) = cause {
        t["check"]["last"]["cause"] = json!(cause);
    }
}

/// То же, пока о туннеле ничего не известно: пробы ещё не было.
pub(super) fn set_unprobed(t: &mut Value, state: &str) {
    set_check(t, state, None);
    t["check"].as_object_mut().unwrap().remove("last");
}

/// Правка `check` из тела запроса — по полям, как в ядре.
pub(super) fn edit_check(t: &mut Value, body: &Value) {
    for (k, v) in body["check"].as_object().into_iter().flatten() {
        t["check"]["settings"][k] = v.clone();
    }
}

/// Запрос, которому файл данных записать нельзя: модуль отвечает `storage_error`.
pub(super) async fn post_unsaved(h: &H, path: &str, body: &Value) {
    let dir = h.data().parent().unwrap().to_owned();
    let mode = |mode| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    let (s, v) = h.post(path, body).await;
    mode(0o700);
    assert_eq!((s, v["code"].as_str()), (500, Some("freevpn.storage_error")), "{v}");
}

pub(super) fn reg_ok_json(id: &str, token: &str) -> String {
    json!({
        "id": id,
        "token": token,
        "warp_enabled": true,
        "account": {"account_type": "free", "warp_plus": false, "license": ""},
        "config": {
            "client_id": "AQID",
            "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
            "interface": {"addresses": {"v4": "172.16.0.2", "v6": "2606:4700:110::2"}}
        }
    })
    .to_string()
}

pub(super) fn reg_disabled_json(id: &str, token: &str) -> String {
    json!({
        "id": id,
        "token": token,
        "warp_enabled": false,
        "account": {"account_type": "free", "warp_plus": false, "license": ""},
        "config": {
            "client_id": "AQID",
            "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
            "interface": {"addresses": {"v4": "172.16.0.2", "v6": "2606:4700:110::2"}}
        }
    })
    .to_string()
}
