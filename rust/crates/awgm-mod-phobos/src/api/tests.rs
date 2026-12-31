use std::path::Path;

use awgm_devkit::rig::mtime;
use serde_json::{Value, json};

use crate::module::tests::{MINE, tunnel};
use crate::runner::tests::{Fleet, fleet};

const TUNNEL: &str = "/api/m/phobos/tunnels/t-aaaaaa";

async fn put(f: &Fleet, path: &str, body: &Value) -> (u16, Value) {
    f.h.rig.call("PUT", path, &body.to_string()).await
}

/// Правки, дошедшие до ядра.
fn edits(f: &Fleet) -> Vec<Value> {
    f.h.rig.fake.requests().into_iter().filter(|r| r.method == "PUT").map(|r| r.body).collect()
}

// Формы ответа, B58, B65. Мутации: поле с ключом в ответе; чужой туннель в списке → красный.
#[tokio::test]
async fn phobos_b65_state_has_the_params_but_not_the_key() {
    let mut foreign = tunnel("t-bbbbbb", true);
    foreign["createdBy"] = Value::Null;
    let mut f = fleet("api65", "run", &[tunnel(MINE, true), foreign]).await;
    f.until(MINE, "running").await;
    let state = f.h.state().await;
    let want = json!({"engine": {"version": "9.9", "state": "ready"}, "tunnels": [{
        "id": MINE, "name": "Work", "server": "vpn.example:51820", "endpoint": "203.0.113.5:51820", "relayPort": 13255,
        "hasKey": true, "masking": null, "idleTimeout": null, "inTimeout": null, "maxDummy": null, "obfuscateBytes": null,
        "mediaPt": null, "mediaSsrc": null, "mediaClock": null, "state": "running", "reason": null, "reasonCode": null,
    }]});
    assert_eq!(state, want);
    f.stop().await;
}

// B55, B56. Мутации: `presharedKey` или часть пира в правке; порт не ушёл; файл прежний; ключ без присланного
// пропал; `null` оставляет прежнее → красный.
#[tokio::test]
async fn phobos_b56_edit_goes_to_the_core_then_to_the_file() {
    let mut f = fleet("api56", "run", &[tunnel(MINE, true)]).await;
    f.run().await;
    f.h.rig.fake.rule("PUT", "/tunnels/", 200, json!({}));
    let all = json!({"server": "new.example:443", "relayPort": 20000, "key": "новый", "masking": "media", "idleTimeout": 60,
        "inTimeout": 0, "maxDummy": 1024, "obfuscateBytes": 16, "mediaPt": 96, "mediaSsrc": 4294967295u32, "mediaClock": 90});
    let (status, answer) = put(&f, TUNNEL, &all).await;
    assert_eq!((status, answer), (204, Value::Null));
    let mut peer = tunnel(MINE, true)["peer"].clone();
    peer["endpoint"] = json!("new.example:443");
    assert_eq!(edits(&f), [json!({"peer": peer, "relayPort": 20000})]);
    let mut saved = all.clone();
    saved["masking"] = json!("MEDIA");
    saved.as_object_mut().unwrap().retain(|field, _| !["server", "relayPort"].contains(&field.as_str()));
    assert_eq!(f.h.saved(MINE), saved);
    f.run().await;
    assert!(f.conf().contains("\nkey = новый\nmasking = MEDIA\n"), "{}", f.conf());
    // Форма целиком: чего нет — то не задано; ключ — прежний.
    let bare = json!({"server": "new.example:443", "relayPort": 20000, "key": null, "masking": null});
    assert_eq!(put(&f, TUNNEL, &bare).await.0, 204);
    assert_eq!(f.h.saved(MINE), json!({"key": "новый"}));
    f.stop().await;
}

// B55. Мутации: проверка после запроса к ядру; без имени поля; присланное в ответе; чужое поле принято → красный.
#[tokio::test]
async fn phobos_b55_bad_values_reach_neither_the_core_nor_the_file() {
    let f = fleet("api55", "run", &[tunnel(MINE, false)]).await;
    let before = mtime(&f.h.rig.data());
    let cases = [
        ("server", json!("127.0.0.1:443")),
        ("relayPort", json!(80)),
        ("relayPort", json!(70000)),
        ("key", json!("чужой\nstatic-bindings = 1")),
        ("masking", json!("чужой")),
        ("idleTimeout", json!(0)),
        ("inTimeout", json!(-1)),
        ("inTimeout", json!(5)),
        ("maxDummy", json!(1025)),
        ("obfuscateBytes", json!(1501)),
        ("mediaPt", json!(128)),
        ("mediaSsrc", json!(4294967296u64)),
        ("mediaClock", json!(1001)),
    ];
    for (field, value) in cases {
        let mut body = json!({"server": "vpn.example:51820", "relayPort": 13255});
        body[field] = value;
        let (status, answer) = put(&f, TUNNEL, &body).await;
        assert_eq!((status, answer["code"].as_str(), answer["details"]["field"].as_str()), (400, Some("phobos.config_invalid"), Some(field)), "{answer}");
        assert!(!answer.to_string().contains("чужой"), "{answer}");
    }
    let (status, answer) = put(&f, TUNNEL, &json!({"server": "vpn.example:51820", "relayPort": 13255, "чужой": 1})).await;
    assert_eq!((status, answer.to_string().contains("чужой")), (400, false), "{answer}");
    assert_eq!(edits(&f), Vec::<Value>::new());
    assert_eq!(mtime(&f.h.rig.data()), before);
    f.stop().await;
}

// B56. Мутации: файл записан до ответа ядра; отказ ядра заменён своим; отказ файла не назван → красный.
#[tokio::test]
async fn phobos_b56_refusals_of_the_core_and_of_the_file() {
    let f = fleet("api56no", "run", &[tunnel(MINE, false)]).await;
    let body = json!({"server": "new.example:443", "relayPort": 20000, "key": "новый"});
    f.h.rig.fake.rule("PUT", "/tunnels/", 409, json!({"code": "conflict", "message": "порт занят туннелем Work"}));
    let (status, answer) = put(&f, TUNNEL, &body).await;
    assert_eq!((status, answer["code"].as_str(), answer["message"].as_str()), (409, Some("conflict"), Some("порт занят туннелем Work")));
    assert_eq!(f.h.saved(MINE)["key"], "секрет");
    f.h.rig.fake.rule("PUT", "/tunnels/", 200, json!({}));
    // Писать стало некуда.
    let dir = f.h.rig.data().parent().map(Path::to_owned).unwrap();
    std::fs::rename(&dir, dir.with_extension("gone")).unwrap();
    let (status, answer) = put(&f, TUNNEL, &body).await;
    assert_eq!((status, answer["message"].as_str()), (500, Some("сервер сохранён, параметры нет: повторите сохранение")), "{answer}");
    assert!(!answer.to_string().contains("новый"));
    f.stop().await;
}

// B53, B55: параметров нет — ключ обязателен, с ним туннель оживает. Мутация: без ключа принять → красный.
#[tokio::test]
async fn phobos_b53_edit_with_a_key_revives_a_tunnel_without_params() {
    let mut f = fleet("api53", "run", &[]).await;
    f.h.tunnels(&[tunnel(MINE, true)]);
    f.h.rig.fake.rule("PUT", "/tunnels/", 200, json!({}));
    assert_eq!(f.tunnel(MINE).await["state"], "no_params");
    let mut body = json!({"server": "vpn.example:51820", "relayPort": 13255});
    let (status, answer) = put(&f, TUNNEL, &body).await;
    assert_eq!((status, answer["details"]["field"].as_str()), (400, Some("key")), "{answer}");
    body["key"] = json!("новый");
    assert_eq!(put(&f, TUNNEL, &body).await.0, 204);
    f.run().await;
    f.until(MINE, "running").await;
    f.stop().await;
}

// B58. Мутация: чужой туннель правится или запускается → красный.
#[tokio::test]
async fn phobos_b58_foreign_and_unknown_tunnels_are_not_found() {
    let mut foreign = tunnel("t-bbbbbb", true);
    foreign["createdBy"] = Value::Null;
    let mut plain = tunnel("t-cccccc", true);
    plain["relayPort"] = Value::Null;
    let f = fleet("api58", "run", &[]).await;
    f.h.tunnels(&[foreign, plain]);
    let body = json!({"server": "vpn.example:51820", "relayPort": 13255, "key": "к"});
    for id in ["t-bbbbbb", "t-cccccc", "t-dddddd", "T"] {
        let path = format!("/api/m/phobos/tunnels/{id}");
        for (method, path, body) in [("PUT", path.clone(), body.to_string()), ("POST", format!("{path}/start"), String::new())] {
            let (status, answer) = f.h.rig.call(method, &path, &body).await;
            assert_eq!((status, answer["code"].as_str()), (404, Some("not_found")), "{method} {path}");
        }
    }
    assert_eq!(edits(&f), Vec::<Value>::new());
    f.stop().await;
}

// B49. Мутация: «Запустить» принято у выключенного → красный.
#[tokio::test]
async fn phobos_b49_disabled_tunnel_is_not_started() {
    let f = fleet("api49", "run", &[tunnel(MINE, false)]).await;
    let (status, answer) = f.h.rig.call("POST", &format!("{TUNNEL}/start"), "").await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("phobos.tunnel_disabled")), "{answer}");
    f.stop().await;
}

// R135. Мутации: MTU не уходит в правке со STUN; уходит при другой маскировке или меньшем MTU; с `privateKey`
// или без прочих полей интерфейса; без строки в журнале → красный.
#[tokio::test]
async fn phobos_r135_stun_edit_carries_the_mtu() {
    let f = fleet("api135", "run", &[tunnel(MINE, false)]).await;
    f.h.rig.fake.rule("PUT", "/tunnels/", 200, json!({}));
    for (masking, mtu, capped) in [("STUN", 1420, true), ("MEDIA", 1420, false), ("AUTO", 1420, false), ("STUN", 1408, false), ("STUN", 1280, false)] {
        let mut t = tunnel(MINE, false);
        t["interface"]["mtu"] = json!(mtu);
        f.h.tunnels(&[t.clone()]);
        awgm_proto::log::take_lines();
        let body = json!({"server": "vpn.example:51820", "relayPort": 13255, "masking": masking});
        assert_eq!(put(&f, TUNNEL, &body).await.0, 204);
        let mut want = json!({"peer": t["peer"], "relayPort": 13255});
        want["peer"]["endpoint"] = json!("vpn.example:51820");
        if capped {
            want["interface"] = t["interface"].clone();
            want["interface"]["mtu"] = json!(1408);
        }
        assert_eq!(edits(&f).pop(), Some(want), "{masking} {mtu}");
        let said = awgm_proto::log::take_lines().iter().any(|l| l.contains("MTU снижен с 1420 до 1408"));
        assert_eq!(said, capped, "{masking} {mtu}");
    }
    f.stop().await;
}
