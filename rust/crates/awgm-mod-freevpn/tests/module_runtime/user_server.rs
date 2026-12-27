//! Исключения, проверка туннеля и история смен.

use super::*;

// B65: город, который выбрал пользователь, провалом не считается; остальные пропускаемые — считаются.
// Мутация: отдать список настроек целиком → красный (выбранная Москва — вечный провал).
#[tokio::test]
async fn exclusions_spare_chosen_place() {
    let h = gw_module("fv-check-spare", json!([])).await;
    let m = h.started().await;
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({"action": "create", "endpoint": "162.159.192.9:2408", "colo": "DME",
                    "reuseAccount": true}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(created_body(&h)["check"]["excludeColos"], json!(["LED"]));
    assert_eq!(m.stop().await, exit::OK);

    let h = gw_module("fv-check-spare-swap", json!([own_warp_tunnel("162.159.192.1:2408")])).await;
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    for (endpoint, colo, want) in [
        ("162.159.192.3:2408", "LED", json!({"excludeColos": ["DME"]})),
        // Правка одной маскировки: место прежнее и без названной площадки.
        ("162.159.192.3:2408", "", Value::Null),
        ("162.159.192.4:2408", "ARN", json!({"excludeColos": ["DME", "LED"]})),
        ("162.159.192.5:2408", "FRA", Value::Null),
    ] {
        let (s, v) = h.post("/api/m/freevpn/apply", &swap_to(endpoint, colo)).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(put_bodies(&h).last().unwrap()["check"], want, "{endpoint} {colo}");
        // Сведение по событию этой же записи ничего не правит.
        wait_event_reason(&mut events, "tunnel_changed").await;
    }
    assert_eq!(put_bodies(&h).len(), 4);
    assert_eq!(m.stop().await, exit::OK);
}

// B65: сервер вписал человек — города у него никто не выбирал, проверка по городу не судит. Поставил модуль —
// список полный, и когда площадка неизвестна. Мутация: полный список без места / поиск без кода места не
// пишет → красный.
#[tokio::test]
async fn user_server_has_no_exclusions() {
    let h = gw_module("fv-check-user", json!([own_warp_tunnel(OLD)])).await;
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "", "")]);
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    user_server(&h, "ok");
    changed(&h, SWAP_ID);
    wait_event_reason(&mut events, "tunnel_changed").await;
    assert_eq!(put_bodies(&h), [json!({"check": {"excludeColos": []}})]);
    // И смена списка его не касается.
    let (s, v) = h.post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA"]})).await;
    assert_eq!((s, count(&h, "PUT", "/tunnels")), (200, 1), "{v}");

    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(put_bodies(&h)[1]["check"], json!({"excludeColos": ["KJA"]}));
    let (s, v) = h.post("/api/m/freevpn/apply", &swap_to("162.159.192.9:2408", "")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(put_bodies(&h)[2]["check"], json!({"excludeColos": []}));
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(count(&h, "PUT", "/tunnels"), 3);

    let h = gw_module("fv-check-user-create", json!([])).await;
    let m = h.started().await;
    let create = json!({"action": "create", "endpoint": "162.159.192.8:2408", "reuseAccount": true});
    let (s, v) = h.post("/api/m/freevpn/apply", &create).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(created_body(&h)["check"]["excludeColos"], json!([]));
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
}

// B65: сменили список в настройках — у каждого своего WARP одна правка одним полем; дальше сводить
// нечего, а чужой WARP и свой не-WARP не трогаются. Мутация: без сравнения с ядром → `PUT` на каждое
// `tunnel.changed`, красный.
#[tokio::test]
async fn config_change_updates_own_tunnels_once() {
    let own = |id: &str| tunnel_json(id, "WARP HEL", "162.159.192.1:2408", Some("freevpn"));
    let h = gw_module("fv-check-config", json!([own("t-chkaaa"), own("t-chkbbb")])).await;
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    assert_eq!(count(&h, "PUT", "/tunnels"), 0, "список прежний");
    let (s, v) = h.post("/api/m/freevpn/config", &json!({"excludeColos": ["WAW", "KJA"]})).await;
    assert_eq!(s, 200, "{v}");
    let want = json!({"check": {"excludeColos": ["KJA", "WAW"]}});
    assert_eq!(put_bodies(&h), [want.clone(), want]);
    let (s, _) = h.post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA", "WAW"]})).await;
    assert_eq!(s, 200);
    h.fake.emit(CoreEvent::TunnelChanged { id: "t-chkaaa".parse().unwrap() });
    h.fake.emit(CoreEvent::Connected { core_version: VERSION.to_owned(), instance_id: "chk".to_owned() });
    wait_event_reason(&mut events, "connected").await;
    assert_eq!(count(&h, "PUT", "/tunnels"), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B65. Мутация: снять условие `owned` либо `is_warp` → красный.
#[tokio::test]
async fn foreign_tunnel_check_untouched() {
    let mut foreign = tunnel_json("t-chkccc", "Чужой WARP", "162.159.192.1:2408", None);
    let mut plain = tunnel_json("t-chkddd", "Свой, не WARP", "203.0.113.5:51820", Some("freevpn"));
    plain["peer"]["publicKey"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=");
    for t in [&mut foreign, &mut plain] {
        t["check"]["settings"]["excludeColos"] = json!(["OVB"]);
    }
    let h = gw_module("fv-check-foreign", json!([foreign, plain])).await;
    let m = h.started().await;
    let (s, v) = h.post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA"]})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B65: модуль ведёт только `excludeColos`; период и способ — пользователя. Туннель прежней сборки
// правится при старте. Мутация: слать весь блок → красный.
#[tokio::test]
async fn converge_keeps_user_interval() {
    let mut tun = own_warp_tunnel("162.159.192.1:2408");
    tun["check"]["settings"] = json!({"enabled": true, "method": "http", "target": "http://a/",
        "intervalSec": 60, "failThreshold": 5, "excludeColos": []});
    let h = gw_module("fv-check-interval", json!([tun])).await;
    let m = h.started().await;
    assert_eq!(put_bodies(&h), [json!({"check": {"excludeColos": ["DME", "LED"]}})]);
    assert_eq!(m.stop().await, exit::OK);
}

// B69: каждая смена сервера — запись истории; правка маскировки у того же сервера — нет, и время
// постановки сервера она не меняет. Мутация: писать всегда → красный.
#[tokio::test]
async fn swap_history_is_written() {
    let h = gw_module("fv-history", json!([own_warp_tunnel("162.159.192.1:2408")])).await;
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let mut disk = h.disk::<Value>();
    disk["owned"] = json!([SWAP_ID]);
    disk["places"] = json!({SWAP_ID: {"colo": "HEL", "endpoint": "162.159.192.1:2408"}});
    std::fs::write(h.data(), disk.to_string()).unwrap();
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    let log = h.disk::<Value>()["swaps"][SWAP_ID].clone();
    let at = log["items"][0]["at"].as_u64().unwrap();
    assert!(at > 1_700_000_000, "{log}");
    let first = json!({"at": at, "auto": false, "oldEndpoint": "162.159.192.1:2408",
        "newEndpoint": "162.159.193.7:2408", "oldColo": "HEL", "colo": "FRA", "pingMs": 20});
    assert_eq!(log, json!({"total": 1, "items": [first]}));
    assert_eq!(h.disk::<Value>()["places"][SWAP_ID]["since"], at);

    // Перепишем время, чтобы увидеть, что вторая запись его не трогает.
    assert_eq!(m.stop().await, exit::OK);
    let mut disk = h.disk::<Value>();
    disk["places"][SWAP_ID]["since"] = json!(5);
    std::fs::write(h.data(), disk.to_string()).unwrap();
    let m = h.started().await;
    let mut same = swap_to("162.159.193.7:2408", "FRA");
    same["awg"] = json!({"jc": 5});
    let (s, v) = h.post("/api/m/freevpn/apply", &same).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(h.disk::<Value>()["swaps"][SWAP_ID]["total"], 1);
    assert_eq!(h.disk::<Value>()["places"][SWAP_ID]["since"], 5);

    let (s, v) = h.post("/api/m/freevpn/apply", &swap_to("162.159.192.9:2408", "ARN")).await;
    assert_eq!(s, 200, "{v}");
    let log = h.disk::<Value>()["swaps"][SWAP_ID].clone();
    assert_eq!((&log["total"], &log["items"][0]), (&json!(2), &first));
    assert_eq!((&log["items"][1]["oldColo"], &log["items"][1]["colo"]), (&json!("FRA"), &json!("ARN")));
    assert_eq!(log["items"][1].get("pingMs"), None);
    assert_eq!(m.stop().await, exit::OK);
}

// B69, B70: история и выключатель уходят вместе с туннелем — и по событию, и при сведении. Мутация:
// не чистить `swaps` либо `autoswapOff` → красный.
#[tokio::test]
async fn deleted_tunnel_drops_swaps_and_switch() {
    for by_event in [true, false] {
        let own = |id: &str| tunnel_json(id, "WARP HEL", "162.159.192.1:2408", Some("freevpn"));
        let list = if by_event { json!([own(SWAP_ID), own("t-keepaa")]) } else { json!([own("t-keepaa")]) };
        let h = gw_module(&format!("fv-drop-swaps-{by_event}"), list).await;
        let log = json!({"total": 7, "items": [{"at": 5, "auto": true, "cause": "no_link",
            "oldEndpoint": "a", "newEndpoint": "b", "verdict": "not_working"}]});
        let mut disk = h.disk::<Value>();
        disk["owned"] = json!([SWAP_ID, "t-keepaa"]);
        disk["swaps"] = json!({SWAP_ID: log.clone(), "t-keepaa": log.clone()});
        disk["autoswapOff"] = json!([SWAP_ID, "t-keepaa"]);
        std::fs::write(h.data(), disk.to_string()).unwrap();
        let mut events = h.hits("POST", "/events");
        let m = h.started().await;
        if by_event {
            assert_eq!(h.disk::<Value>()["swaps"][SWAP_ID], log);
            h.fake.emit(CoreEvent::TunnelDeleted { id: SWAP_ID.parse().unwrap() });
            wait_event_reason(&mut events, "tunnel_deleted").await;
        }
        let disk = h.disk::<Value>();
        assert_eq!(disk["swaps"], json!({"t-keepaa": log}), "{by_event}");
        assert_eq!(disk["autoswapOff"], json!(["t-keepaa"]), "{by_event}");
        assert_eq!(m.stop().await, exit::OK);
    }
}
