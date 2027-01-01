//! Открытое соседям: что из ответа `fircd` уходит читающему (`firc.groups`, `firc.policies`).

use super::*;

/// Ответ `Proxy::groups`, когда `fircd` отвечает `status` и `body`: статус, текст тела и запросы `fircd`.
async fn read(status: u16, body: String) -> (u16, String, Vec<Hit>) {
    let x = fx("groups", move |_| Response::builder().status(status).header(header::SET_COOKIE, "s=1").header("x-list", "SECRET-header").body(Body::from(body.clone())).unwrap()).await;
    let resp = match Proxy::new(x.sock.clone()).groups().await {
        Ok(g) => axum::response::Json(g).into_response(),
        Err(r) => r,
    };
    let (status, headers, bytes) = read_all(resp).await;
    assert_eq!(headers.keys().map(|k| k.as_str()).collect::<Vec<_>>(), ["content-type"], "заголовки fircd не уходят");
    let hits = x.hits.lock().unwrap().clone();
    (status.as_u16(), String::from_utf8(bytes.to_vec()).unwrap(), hits)
}

/// Все поля `types.GroupRes`; там, где секрет или лишнее, — метка `SECRET`.
fn full(interface: Value) -> Value {
    json!({
        "id": "0a1b2c3d", "name": "Routing", "enable": true, "live": false, "liveReason": "brand-new",
        "interface": interface, "active": "nwg1",
        "interfaces": [{"name": "nwg1", "state": "dead", "since": 1797800000, "check": "blocked", "error": "SECRET-error"}],
        "check": "https://SECRET-check", "icon": "SECRET-icon", "mark": 1074069504, "block": "SECRET-block", "cloudflare": true,
        "devices": {"mac": ["SECRET-mac"], "ip": ["SECRET-ip"]},
        "resolve": {"tunnel": false, "server": "SECRET-resolve", "fallback": true},
        "resolver": {"servers": ["SECRET-resolver"], "source": "group"},
        "rules": [{"id": "r", "rule": "SECRET-rule"}],
        "lists": [{"id": "l", "url": "https://SECRET-url", "savedUrl": "https://SECRET-saved"}],
        "newField": "SECRET-new"
    })
}

// Мутации: поле `lists` в типе; `Value` вместо типа; `with_rules=true` в запросе; `mark` — без значения по умолчанию.
#[tokio::test]
async fn groups_give_only_named_fields() {
    let bare = json!({"id": "1", "name": "B", "enable": false, "live": true, "interface": "nwg0", "devices": {"mac": ["SECRET-bare"]}});
    let body = json!({"groups": [full(json!(["nwg1", "nwg0"])), bare], "extra": "SECRET-top"});
    let (status, text, hits) = read(200, body.to_string()).await;
    assert!(!text.contains("SECRET"), "{text}");
    let want = json!({"groups": [
        {"id": "0a1b2c3d", "name": "Routing", "enable": true, "live": false, "liveReason": "brand-new",
         "interface": ["nwg1", "nwg0"], "active": "nwg1",
         "interfaces": [{"name": "nwg1", "state": "dead", "since": 1797800000, "check": "blocked"}], "mark": 1074069504},
        {"id": "1", "name": "B", "enable": false, "live": true, "interface": "nwg0", "mark": 0},
    ]});
    assert_eq!((status, serde_json::from_str::<Value>(&text).unwrap()), (200, want));
    let [hit] = &hits[..] else { panic!("запросов {}", hits.len()) };
    assert_eq!((hit.method.as_str(), hit.path.as_str(), hit.query.as_deref()), ("GET", "/api/v1/groups", None));
}

// Мутации: отказ `fircd` — его словами (`reshape`); предел снят; не та форма — не 502.
#[tokio::test]
async fn groups_refusals() {
    let (status, text, _) = read(500, json!({"error": "list https://SECRET", "name": "SECRET-name"}).to_string()).await;
    assert_eq!((status, serde_json::from_str::<Value>(&text).unwrap()), (500, json!({"code": "firc.daemon", "message": "демон FIRC отказал"})));
    let huge = json!({"groups": [], "pad": "x".repeat(1 << 20)}).to_string();
    let wrong = json!({"groups": [{"id": "SECRET-id"}]}).to_string();
    for body in ["<html>SECRET".to_owned(), wrong, huge] {
        let (status, text, _) = read(200, body).await;
        assert_eq!((status, serde_json::from_str::<Value>(&text).unwrap()["code"].as_str()), (502, Some("firc.upstream_unavailable")), "{text}");
        assert!(!text.contains("SECRET"), "{text}");
    }
    let dir = TmpDir::new("groups-down");
    let down = Proxy::new(dir.join("firc.sock")).groups().await.err().unwrap();
    let (status, _, body) = read_json(down).await;
    assert_eq!((status.as_u16(), body["code"].as_str()), (502, Some("firc.upstream_unavailable")));
}

// Мутации: `mac:` и адрес уходят; `deny` забыт; повтор; группа без списков — отказ.
#[tokio::test]
async fn policies_named_by_groups() {
    let of = |allow: Value, deny: Value| json!({"id": "1", "name": "SECRET", "enable": false, "devices": {"allow": allow, "deny": deny}});
    let body = json!({"groups": [
        of(json!(["policy:Дети и гости", "mac:SECRET", "192.168.1.5"]), json!(null)),
        of(json!([]), json!(["policy:Policy1", "policy:Дети и гости"])),
        {"id": "2"}, {"id": "3", "devices": null},
    ]});
    let x = fx("policies", move |_| Response::new(Body::from(body.to_string()))).await;
    let got = Proxy::new(x.sock.clone()).policies().await.ok().unwrap();
    assert_eq!(serde_json::to_value(got).unwrap(), json!({"policies": ["Policy1", "Дети и гости"]}));
}
