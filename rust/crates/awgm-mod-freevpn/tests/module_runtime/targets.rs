//! Цели: место туннеля и исключённые площадки.

use super::*;

pub(super) fn disk_json(h: &H) -> Value {
    serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap()
}

/// Туннель `id` из `GET /targets`.
pub(super) async fn target_of(h: &H, id: &str) -> Value {
    let (s, v) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s, 200, "{v}");
    v["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap_or_else(|| panic!("нет туннеля {id}: {v}"))
        .clone()
}

// B41, B43: место сервера (`colo`) пишется при создании и смене, отдаётся в `/targets` и
// переживает перезапуск; смена на сервер с неизвестным местом прежнее не оставляет.
#[tokio::test]
async fn freevpn_targets_report_place_of_owned_tunnel() {
    let h = H::new("fv-place").await;
    let init = ModuleData {
        account: Some(sample_acct("place-prim", "tok-place", [91u8; 32])),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec(&init).unwrap()).unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-plcaaa"}));
    h.fake.rule("PUT", "/tunnels/t-plcaaa", 204, Value::Null);

    let m = h.started().await;
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.1:2408",
                "colo": "HEL",
                "reuseAccount": true
            }),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel_json("t-plcaaa", "WARP HEL", "162.159.192.1:2408", Some("freevpn")),
            tunnel_json("t-forgn2", "Чужой", "162.159.192.9:2408", None),
        ]),
    );
    let t = target_of(&h, "t-plcaaa").await;
    assert_eq!(t["colo"], "HEL");
    let foreign = target_of(&h, "t-forgn2").await;
    assert!(foreign.get("colo").is_none(), "{foreign}");

    live_core(
        &h,
        "t-plcaaa",
        json!([tunnel_json("t-plcaaa", "WARP HEL", "162.159.192.1:2408", Some("freevpn"))]),
        |_| true,
    );
    let swap = |endpoint: &str, place: Value| {
        let mut b = json!({"action": "swap", "targetId": "t-plcaaa", "endpoint": endpoint});
        b.as_object_mut().unwrap().extend(place.as_object().unwrap().clone());
        b
    };
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &swap("162.159.192.2:2408", json!({"colo": "FRA"})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let t = target_of(&h, "t-plcaaa").await;
    assert_eq!(t["colo"], "FRA");
    assert_eq!(m.stop().await, exit::OK);

    let m = h.started().await;
    let t = target_of(&h, "t-plcaaa").await;
    assert_eq!(t["colo"], "FRA", "место обязано читаться с диска");

    // Тот же сервер (правка одной маскировки): место прежнее и верное.
    let (s, v) = h
        .post("/api/m/freevpn/apply", &swap("162.159.192.2:2408", json!({})))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(target_of(&h, "t-plcaaa").await["colo"], "FRA");

    let (s, v) = h
        .post("/api/m/freevpn/apply", &swap("162.159.192.3:2408", json!({})))
        .await;
    assert_eq!(s, 200, "{v}");
    let t = target_of(&h, "t-plcaaa").await;
    assert!(
        t.get("colo").is_none(),
        "у нового сервера осталось место прежнего: {t}"
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B43: место — свойство сервера. Адрес сменили в карточке туннеля мимо модуля — место прежнего
// сервера не показывается.
#[tokio::test]
async fn freevpn_place_hidden_when_server_changed_elsewhere() {
    let h = H::new("fv-place-moved").await;
    std::fs::write(
        h.data(),
        json!({
            "schema": 1,
            "owned": ["t-plcbbb"],
            "places": {
                "t-plcbbb": {"colo": "HEL", "loc": "FI", "endpoint": "162.159.192.1:2408"},
            },
        })
        .to_string(),
    )
    .unwrap();
    let list = |endpoint: &str| {
        json!([tunnel_json("t-plcbbb", "WARP HEL", endpoint, Some("freevpn"))])
    };
    h.fake.rule("GET", "/tunnels", 200, list("162.159.192.1:2408"));
    let m = h.started().await;
    assert_eq!(target_of(&h, "t-plcbbb").await["colo"], "HEL");

    h.fake.rule("GET", "/tunnels", 200, list("162.159.192.7:2408"));
    let t = target_of(&h, "t-plcbbb").await;
    assert!(t.get("colo").is_none(), "{t}");
    assert_eq!(m.stop().await, exit::OK);
}

// B41: исход `PUT` неизвестен (ядро ответило 5xx) — модуль один раз перечитывает туннель и
// отвечает по факту.
#[tokio::test]
async fn freevpn_apply_swap_unknown_put_outcome_is_checked_once() {
    const NEW: &str = "162.159.192.3:2408";
    for (name, outcome, endpoint, want) in [
        ("applied", "applied", NEW, (200, Value::Null)),
        ("refused", "refused", NEW, (502, json!("freevpn.tunnels_unavailable"))),
        ("silent", "silent", NEW, (502, json!("freevpn.outcome_unknown"))),
        // Меняли одну маскировку: по адресу исход не узнать.
        ("same", "applied", "162.159.192.1:2408", (502, json!("freevpn.outcome_unknown"))),
    ] {
        let h = gw_module(
            &format!("fv-swap-5xx-{name}"),
            json!([own_warp_tunnel("162.159.192.1:2408")]),
        )
        .await;
        put_answers_5xx(&h, outcome);
        // Событие вызвало бы ещё и сведение с ядром, а здесь считаются чтения самой смены.
        *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
        let m = h.started().await;
        let reads = count(&h, "GET", "/tunnels");
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({"action": "swap", "targetId": SWAP_ID, "endpoint": endpoint,
                        "colo": "FRA"}),
            )
            .await;
        assert_eq!((s, v["code"].clone()), want, "{name}: {v}");
        if want.1 == "freevpn.outcome_unknown" {
            assert_eq!(v["message"], SWAP_UNKNOWN, "{name}");
        }
        assert_eq!(count(&h, "PUT", "/tunnels"), 1, "{name}");
        assert_eq!(count(&h, "GET", "/tunnels") - reads, 2, "{name}: снимок до и после PUT");
        let place = disk_json(&h)["places"][SWAP_ID]["colo"].clone();
        assert_eq!(place, if name == "applied" { "FRA" } else { "" }, "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// Место уходит с туннелем: и по `tunnel.deleted`, и при сведении на старте. Страна (`loc`) в файле —
// от прежних сборок: он читается, а поле уходит с первой записью.
#[tokio::test]
async fn freevpn_place_removed_with_tunnel() {
    let h = H::new("fv-place-del").await;
    std::fs::write(
        h.data(),
        json!({
            "schema": 1,
            "owned": ["t-plcbbb", "t-plcccc"],
            "places": {
                "t-plcbbb": {"colo": "HEL", "loc": "FI", "endpoint": "162.159.192.1:2408"},
                "t-plcccc": {"colo": "FRA", "loc": "DE", "endpoint": "162.159.192.2:2408"},
            },
        })
        .to_string(),
    )
    .unwrap();
    let kept = tunnel_json("t-plcccc", "WARP FRA", "162.159.192.2:2408", Some("freevpn"));
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel_json("t-plcbbb", "WARP HEL", "162.159.192.1:2408", Some("freevpn")),
            kept,
        ]),
    );
    let m = h.started().await;
    assert_eq!(disk_json(&h)["places"].as_object().unwrap().len(), 2);

    let mut events = h.hits("POST", "/events");
    h.fake.rule("GET", "/tunnels", 200, json!([kept]));
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-plcbbb".parse().unwrap(),
    });
    wait_event_reason(&mut events, "tunnel_deleted").await;
    assert_eq!(
        disk_json(&h)["places"],
        json!({"t-plcccc": {"colo": "FRA", "endpoint": "162.159.192.2:2408", "since": 0}})
    );
    assert_eq!(m.stop().await, exit::OK);

    // Второй туннель удалён, пока модуль стоял.
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;
    assert!(disk_json(&h).get("places").is_none(), "{}", disk_json(&h));
    assert_eq!(m.stop().await, exit::OK);
}

async fn exclude_colos_of(h: &H) -> Value {
    let (s, v) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s, 200, "{v}");
    v["config"]["excludeColos"].clone()
}

// B37: пропускаемые серверы — в настройках модуля. Нет поля в файле — умолчание; сохранённый
// пустой список остаётся пустым; патч без поля список не трогает.
#[tokio::test]
async fn freevpn_config_exclude_colos_default_patch_and_empty() {
    let h = H::new("fv-excl").await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;
    assert_eq!(exclude_colos_of(&h).await, json!(["DME", "LED"]));

    let (s, v) = h
        .post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA"]}))
        .await;
    assert_eq!((s, &v["excludeColos"]), (200, &json!(["KJA"])));
    let (s, v) = h
        .post("/api/m/freevpn/config", &json!({"scanInterface": ""}))
        .await;
    assert_eq!((s, &v["excludeColos"]), (200, &json!(["KJA"])));
    assert_eq!(m.stop().await, exit::OK);

    let m = h.started().await;
    assert_eq!(exclude_colos_of(&h).await, json!(["KJA"]));
    let (s, v) = h
        .post("/api/m/freevpn/config", &json!({"excludeColos": []}))
        .await;
    assert_eq!((s, &v["excludeColos"]), (200, &json!([])));
    assert_eq!(m.stop().await, exit::OK);

    let m = h.started().await;
    assert_eq!(exclude_colos_of(&h).await, json!([]));
    assert_eq!(m.stop().await, exit::OK);

    // Файл прежнего модуля: `config` есть, поля `excludeColos` и раздела `places` нет.
    std::fs::write(
        h.data(),
        r#"{"schema":1,"tunnelAccounts":[],"config":{"autoRename":false,"awg":{"jc":7}},"owned":[]}"#,
    )
    .unwrap();
    let m = h.started().await;
    assert_eq!(exclude_colos_of(&h).await, json!(["DME", "LED"]));
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["config"]["awg"]["jc"], 7);
    // Настройка прежних сборок читается и отбрасывается.
    assert_eq!(st["config"].get("autoRename"), None);
    let (s, v) = h
        .post("/api/m/freevpn/config", &json!({"awg": {"jc": 8}}))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(disk_json(&h)["config"].get("autoRename"), None);
    assert_eq!(m.stop().await, exit::OK);
}

// B37: код площадки — три латинские буквы в верхнем регистре; негодный список не сохраняется.
#[tokio::test]
async fn freevpn_config_exclude_colos_rejects_bad_code() {
    let h = H::new("fv-excl-bad").await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;
    let (s, v) = h
        .post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA"]}))
        .await;
    assert_eq!(s, 200, "{v}");
    let before = std::fs::read(h.data()).unwrap();
    // 65 кодов ядро в проверку туннеля не примет.
    let many: Vec<String> = (0..65u8)
        .map(|i| String::from_utf8(vec![b'A', b'A' + i / 26, b'A' + i % 26]).unwrap())
        .collect();
    for bad in [
        json!(["LED", "moscow"]),
        json!(["LED", "kja"]),
        json!(["LED", "K1A"]),
        json!(["LED", "KJ"]),
        json!(["LED", ""]),
        json!(many),
    ] {
        let (s, v) = h
            .post(
                "/api/m/freevpn/config",
                &json!({"scanInterface": "eth3", "excludeColos": bad}),
            )
            .await;
        assert_eq!(
            (s, v["code"].as_str()),
            (400, Some("freevpn.invalid_input")),
            "{bad:?}: {v}"
        );
    }
    assert_eq!(std::fs::read(h.data()).unwrap(), before);
    assert_eq!(m.stop().await, exit::OK);
}
