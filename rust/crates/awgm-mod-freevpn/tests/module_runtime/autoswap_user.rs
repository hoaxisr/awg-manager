//! Автозамена: переезд и вмешательство пользователя.

use super::*;

/// Сервер работает, но переехал в пропускаемый город.
fn moves_to_skipped_city(h: &H) {
    core_set(h, SWAP_ID, |t| set_check(t, "down", Some("skipped_place")));
    check_event(h, SWAP_ID, CheckEvent::Failed);
}

// B69: куда сервер переехал, говорит проверка на момент повода — и только при этом поводе. Первая находка
// молчит: запись одна, город в ней тот же. Мутация: не писать / писать при любой причине → красный.
#[tokio::test]
async fn moved_swap_names_the_new_city() {
    for (cause, moved_to) in [("skipped_place", Some("DME")), ("not_warp", None)] {
        let h = auto_module(&format!("fv-auto-city-{cause}"), |ep| ep == THREE[1]).await;
        install_scout_lines(&h, &[0, 1].map(|n| scout_hit(THREE[n], 20, "FRA", "DE")));
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        core_set(&h, SWAP_ID, |t| {
            set_check(t, "down", Some(cause));
            t["check"]["last"]["colo"] = json!("DME");
        });
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        assert_swapped(&auto_end(&h, &mut events).await);
        let row = auto_row(&h, SWAP_ID).await;
        let swap = &row["swaps"][0];
        assert_eq!((&swap["newEndpoint"], &swap["cause"]), (&json!(THREE[1]), &json!(cause)));
        assert_eq!(swap.get("movedTo"), moved_to.map(|c| json!(c)).as_ref(), "{swap}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

/// Модуль, чей сервер `OLD` поставлен в Хельсинки; маскировку подбор меняет.
async fn moved_module(name: &str) -> (H, PathBuf) {
    let h = auto_module(name, |ep| ep == OLD).await;
    core_set(&h, SWAP_ID, |t| t["interface"]["awg"]["jc"] = json!(3));
    edit_disk(&h, |d| {
        d["owned"] = json!([SWAP_ID]);
        d["places"][SWAP_ID] = json!({"colo": "HEL", "endpoint": OLD, "since": 5});
        d["masks"] = json!({SWAP_ID: "отпечаток"});
        d["swaps"] = json!({SWAP_ID: {"total": 9, "items": []}});
    });
    let log = install_scout_runs(&h, &[vec![scout_done(400)], three_hits()]);
    (h, log)
}

/// Туннель и всё, что модуль о нём помнит, — как до операции.
fn assert_moved_back(h: &H, disk: &Value) {
    assert_eq!(h.disk::<Value>(), *disk);
    let t = h.tunnels.lock().unwrap()[0].clone();
    assert_eq!((&t["peer"]["endpoint"], &t["interface"]["awg"]["jc"]), (&json!(OLD), &json!(3)));
    assert_eq!(t["check"]["settings"]["excludeColos"], json!(["DME", "LED"]));
}

// B67: сервер «переехал», но работает, а найденные туннелю не ответили — прежний возвращается вместе со своей
// маскировкой и местом. Смены не было: ни в истории, ни в счёте незаработавших; поиск считается пустым.
// Мутация: не возвращать / оставить подобранную маскировку / запись или место новые → красный.
#[tokio::test]
async fn moved_server_returns_if_none_answers() {
    let (h, log) = moved_module("fv-auto-moved").await;
    let m = h.started().await;
    let disk = h.disk::<Value>();
    let mut events = h.hits("POST", "/events");
    moves_to_skipped_city(&h);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], THREE[1], THREE[2], OLD]));
    assert_ne!(put_bodies(&h)[0]["interface"]["awg"]["jc"], 3);
    assert_moved_back(&h, &disk);
    assert_eq!(
        (&row["lastAttempt"]["result"], &row["nextIn"], &row["since"]),
        (&json!("empty"), &json!(1), &json!(5)),
        "{row}"
    );
    install_scout_lines(&h, &[scout_done(400)]);
    let ran = scout_runs(&log).len();
    moves_to_skipped_city(&h);
    auto_end(&h, &mut events).await;
    let next = scout_runs(&log)[ran].clone();
    let shut: Vec<&str> = THREE.into_iter().chain([OLD]).collect();
    assert_eq!((&next["max_candidates"], &next["exclude_endpoints"]), (&json!(1500), &json!(shut)));
    assert_eq!(m.stop().await, exit::OK);
}

// B67, B69: возврат прежнего сервера кончился сбоем ядра. Туннель на прежнем — всё как до операции; нет —
// смена остаётся в истории. Мутация: не перечитывать / отменять смену, не сверив адрес → красный.
#[tokio::test]
async fn lost_answer_to_the_return() {
    for applied in [true, false] {
        let (h, _) = moved_module(&format!("fv-auto-moved-lost-{applied}")).await;
        let (fake, mode) = (h.fake.clone(), h.core_mode.clone());
        h.fake.on("PUT", "/tunnels/", move |r| {
            if r.body["peer"]["endpoint"] == OLD {
                fake.rule("PUT", "/tunnels/", 502, json!({"code": "internal", "message": "сбой"}));
            } else if r.body["peer"]["endpoint"] == THREE[2] && !applied {
                *mode.lock().unwrap() = CoreMode::Refuses;
            }
        });
        let m = h.started().await;
        let disk = h.disk::<Value>();
        let mut events = h.hits("POST", "/events");
        moves_to_skipped_city(&h);
        auto_end(&h, &mut events).await;
        assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], THREE[1], THREE[2], OLD]));
        if applied {
            assert_moved_back(&h, &disk);
        } else {
            let now = h.disk::<Value>();
            assert_eq!(now["places"][SWAP_ID]["endpoint"], THREE[2]);
            assert_eq!((&now["swaps"][SWAP_ID]["total"], swap_items(&h).len()), (&json!(10), 1));
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: автоподмену выключили, пока туннель стоял на молчащей находке: чинить его больше некому. Мутация:
// возвращать прежний только после неудачи → красный.
#[tokio::test]
async fn switch_off_returns_moved_server() {
    let (mut h, _) = moved_module("fv-auto-moved-off").await;
    h.waits.connect = WAIT_FOREVER;
    let m = h.started().await;
    let mut disk = h.disk::<Value>();
    disk["autoswapOff"] = json!([SWAP_ID]);
    let mut events = h.hits("POST", "/events");
    let mut puts = h.hits("PUT", "/tunnels");
    moves_to_skipped_city(&h);
    recv_timeout(&mut puts, "первая находка").await;
    first_hit_placed(&h, &mut events).await;
    assert_eq!(switch(&h, SWAP_ID, false).await.0, 200);
    recv_timeout(&mut puts, "возврат").await;
    while h.disk::<Value>() != disk {
        recv_timeout(&mut events, "возврат записан").await;
    }
    assert_moved_back(&h, &disk);
    assert_eq!(m.stop().await, exit::OK);
}

/// Операция записала первую находку вместо переехавшего сервера и ждёт, что туннель ответит; `act` её прерывает.
/// Возвращает все `PUT` модуля.
async fn moved_then(name: &str, act: impl AsyncFnOnce(&H)) -> Vec<(String, String)> {
    let (mut h, _) = moved_module(name).await;
    h.waits.connect = WAIT_FOREVER;
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    moves_to_skipped_city(&h);
    first_hit_placed(&h, &mut events).await;
    act(&h).await;
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    assert_eq!(m.stop().await, exit::OK);
    written_endpoints(&h)
}

// B67: сервер, вписанный человеком, прежним не заменяется, даже если автоподмену тут же выключили.
// Мутация: возвращать, не сверяя адрес → красный.
#[tokio::test]
async fn return_leaves_user_choice() {
    let puts = moved_then("fv-auto-moved-user", async |h| {
        user_server(h, "down");
        assert_eq!(switch(h, SWAP_ID, false).await.0, 200);
    })
    .await;
    assert_eq!(puts, pairs("PUT", &THREE[..1]));
}

// B67: туннель выключили, пока он стоял на находке: возвращать связь некому. Мутация: не смотреть
// `enabled` → красный.
#[tokio::test]
async fn return_leaves_disabled_tunnel() {
    let puts = moved_then("fv-auto-moved-disabled", async |h| {
        core_set(h, SWAP_ID, |t| t["enabled"] = json!(false));
        assert_eq!(switch(h, SWAP_ID, false).await.0, 200);
    })
    .await;
    assert_eq!(puts, pairs("PUT", &THREE[..1]));
}

// B67: автоподмену выключили, пока ядро пишет следующую находку: вторая запись поверх неё не уходит.
// Мутация: не смотреть, идёт ли `PUT` → красный.
#[tokio::test]
async fn switch_off_does_not_race_the_put() {
    let (mut h, _) = moved_module("fv-auto-moved-race").await;
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core.hold("PUT /tunnels");
    moves_to_skipped_city(&h);
    recv_timeout(&mut core.held, "первый PUT").await;
    core.release.notify_one();
    recv_timeout(&mut core.held, "второй PUT").await;
    core.hold("-");
    assert_eq!(switch(&h, SWAP_ID, false).await.0, 200);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    // Время на лишнюю запись: ей хватило бы двух запросов к ядру.
    for _ in 0..20 {
        autoswap_rows(&h).await;
    }
    core.release.notify_one();
    while swap_items(&h)[0]["newEndpoint"] != THREE[1] {
        recv_timeout(&mut events, "вторая запись").await;
    }
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(written_endpoints(&h), pairs("PUT", &THREE[..2]));
}

// B67, B68: маскировку туннеля человек поправил, пока операция ждала ответа находки. Ни следующая находка,
// ни возврат прежнего сервера её не затирают. Мутация: слать подобранную / возвращать прежнюю → красный.
#[tokio::test]
async fn user_masking_survives_the_operation() {
    for (at, edited) in [(0, "первой"), (2, "последней")] {
        let (h, _) = moved_module(&format!("fv-auto-user-mask-{at}")).await;
        let (fake, list) = (h.fake.clone(), h.tunnels.clone());
        h.fake.on("PUT", "/tunnels/", move |r| {
            if r.body["peer"]["endpoint"] == THREE[at] {
                let mut list = list.lock().unwrap();
                list[0]["interface"]["awg"]["jc"] = json!(77);
                fake.rule("GET", "/tunnels", 200, list.clone());
            }
        });
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        moves_to_skipped_city(&h);
        auto_end(&h, &mut events).await;
        assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], THREE[1], THREE[2], OLD]));
        for (n, body) in put_bodies(&h).iter().enumerate() {
            assert_eq!(body["interface"].is_object(), n <= at, "поправил на {edited}: {n}");
        }
        assert_eq!(h.tunnels.lock().unwrap()[0]["interface"]["awg"]["jc"], 77);
        assert_eq!(h.disk::<Value>().get("masks"), None, "маскировка больше не от модуля");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: поиск занял пользователь, автоподмена включена: туннель починит следующая серия провалов.
// Мутация: возвращать прежний после любой отмены → красный.
#[tokio::test]
async fn user_takes_moved_tunnel() {
    let puts = moved_then("fv-auto-moved-taken", async |h| {
        let (s, v) = h.post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID})).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(h.post("/api/m/freevpn/get-warp/stop", &json!({})).await.0, 200);
    })
    .await;
    assert!(!puts.contains(&("PUT".to_owned(), OLD.to_owned())), "{puts:?}");
}

// B67: сервер найден, но к записи туннель уже ожил — событие об этом ещё в пути. Мутация: писать без
// проверки → красный.
#[tokio::test]
async fn recovered_by_core_cancels_before_put() {
    let h = auto_module("fv-auto-late-ok", |_| true).await;
    let (_, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    drop(open_gate(&gate).await);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    assert_eq!(auto_row(&h, SWAP_ID).await["lastAttempt"]["result"], "cancelled");
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B52, B66, B69: ни один из трёх серверов не ответил — в истории одна смена, поиск считается пустым, и
// следующий не берёт ни одного из них. Мутация: запись на каждый сервер / причина потеряна → красный.
#[tokio::test]
async fn silent_servers_are_one_swap() {
    let h = auto_module("fv-auto-silent", |_| false).await;
    let log = install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    logged("");
    goes_down(&h, SWAP_ID);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(logged("W "), 1, "одна строка на операцию, а не на сервер");
    assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.not_connected", "{row}");
    assert_eq!(written_endpoints(&h), pairs("PUT", &THREE));
    let items = swap_items(&h);
    assert_eq!(items.len(), 1);
    assert_eq!(
        (&items[0]["oldEndpoint"], &items[0]["newEndpoint"], &items[0]["cause"], items[0].get("verdict")),
        (&json!(OLD), &json!(THREE[2]), &json!("no_link"), None)
    );
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    assert_eq!(logged("W "), 0, "причина та же");
    assert_eq!(swap_items(&h)[0]["verdict"], "not_working");
    let second = &scout_runs(&log)[1];
    assert_eq!((&second["max_candidates"], &second["exclude_endpoints"]), (&json!(1500), &json!(THREE)));
    assert_eq!(m.stop().await, exit::OK);
}

// B67: пользователь занимает поиск сразу — автоподмена уступает. Сервер, поставленный им, начинает счёт
// заново. Мутация: `409` пользователю / не забывать обрыв → красный.
#[tokio::test]
async fn user_start_preempts_auto() {
    let h = auto_module("fv-auto-yield", |_| true).await;
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;

    for (path, body) in [
        ("get-warp/start", json!({"targetId": SWAP_ID})),
        ("scan/start", json!({})),
        ("find-junk/start", json!({"i1Profile": "none"})),
        ("account/address", json!({"address": "172.16.0.9"})),
        ("apply", swap_to("162.159.192.9:2408", "ARN")),
    ] {
        h.install_fake_warpscout("#!/bin/sh\ncat >/dev/null\nexec sleep 30\n");
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        wait_event_reason(&mut events, "get_warp_stage").await;
        let (s, v) = h.post(&format!("/api/m/freevpn/{path}"), &body).await;
        assert_eq!(s, 200, "{path}: {v}");
        assert_eq!(get_warp_state(&h).await["running"], path == "get-warp/start", "{path}");
        wait_event_reason(&mut events, "get_warp_finished").await;
        for stop in ["get-warp/stop", "scan/stop", "find-junk/stop"] {
            assert_eq!(h.post(&format!("/api/m/freevpn/{stop}"), &json!({})).await.0, 200);
        }
        while events.try_recv().is_ok() {}
    }

    // Пустой поиск был один, но сервер с тех пор сменил пользователь: счёт с начала.
    std::fs::remove_file(&log).unwrap();
    install_scout_lines(&h, &[scout_done(400)]);
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    assert_eq!(scout_runs(&log)[0]["max_candidates"], 400);
    assert_eq!(m.stop().await, exit::OK);
}

// B67: основной аккаунт удалён, а туннель живёт со своим ключом: регистрация нового тоже идёт раньше
// автоподмены. Мутация: уступать только перевыпуску → `409`, красный.
#[tokio::test]
async fn register_preempts_auto() {
    let mut h = auto_module("fv-auto-register", |_| true).await;
    let _fetch = FetchServer::install(&mut h, |_| (200, reg_ok_json("new-reg", "tok-new")));
    edit_disk(&h, |d| {
        let account = d.as_object_mut().unwrap().remove("account").unwrap();
        d["owned"] = json!([SWAP_ID]);
        d["tunnelAccounts"] = json!([{"tunnelMode": "kernel", "tunnelId": SWAP_ID, "account": account}]);
    });
    h.install_fake_warpscout("#!/bin/sh\ncat >/dev/null\nexec sleep 30\n");
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    let (s, v) = h.post("/api/m/freevpn/account/register", &json!({})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(h.disk::<Value>()["account"]["id"], "new-reg");
    assert_eq!(m.stop().await, exit::OK);
}

const PROTON_ID: &str = "t-prtnaa";

/// Модуль с работающим туннелем WARP и учётной записью ProtonVPN; `own_proton` — и с её туннелем.
async fn auto_module_with_proton(name: &str, own_proton: bool) -> H {
    let acct = sample_free_proton(91, 4_000_000_000, 3_900_000_000, 1_700_000_000);
    let mut tunnels = vec![own_warp_tunnel(OLD)];
    if own_proton {
        let server = &acct.servers[0];
        let mut t = tunnel_json(PROTON_ID, "ProtonVPN", &server.endpoint, Some("freevpn"));
        t["publicKey"] = json!(acct.public_key);
        t["peer"]["publicKey"] = json!(server.public_key);
        tunnels.push(t);
    }
    let mut h = gw_module(name, json!(tunnels)).await;
    h.waits.connect = WAIT_SHORT;
    edit_disk(&h, |d| d["proton"] = serde_json::to_value(&acct).unwrap());
    h
}

// B67, B70, B78: лежащий туннель ProtonVPN автоподмена не ищет и не правит, выключателя у него нет.
// Мутация: `own_warp` без `is_warp` → красный.
#[tokio::test]
async fn auto_leaves_proton_tunnel_alone() {
    let h = auto_module_with_proton("fv-auto-proton", true).await;
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let m = h.started().await;
    let rows = autoswap_rows(&h).await;
    assert_eq!(rows.iter().map(|r| &r["tunnelId"]).collect::<Vec<_>>(), [SWAP_ID]);
    assert_eq!(switch(&h, PROTON_ID, false).await.0, 400);

    let (mut events, mut reads) = (h.hits("POST", "/events"), h.hits("GET", "/tunnels"));
    goes_down(&h, PROTON_ID);
    settled(&h, &mut reads, 1).await;
    assert_eq!((searches(&mut events), log.exists()), (0, false));

    let (s, v) = h.post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA"]})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(count(&h, "PUT", &format!("/tunnels/{SWAP_ID}")), 1);
    assert_eq!(count(&h, "PUT", &format!("/tunnels/{PROTON_ID}")), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B67, B78: создание туннеля ProtonVPN и смена его сервера отменяют автоподмену, а не получают её `409`;
// проверку WARP модуль им не ставит. Мутация: не звать `yield_auto` / `exclude_colos` у ProtonVPN → красный.
#[tokio::test]
async fn proton_apply_preempts_auto() {
    for (action, method) in [("create", "POST"), ("swap", "PUT")] {
        let h = auto_module_with_proton(&format!("fv-auto-proton-{action}"), action == "swap").await;
        h.install_fake_warpscout("#!/bin/sh\ncat >/dev/null\nexec sleep 30\n");
        let m = h.started().await;
        let (mut events, mut writes) = (h.hits("POST", "/events"), h.hits(method, "/tunnels"));
        goes_down(&h, SWAP_ID);
        wait_event_reason(&mut events, "get_warp_stage").await;
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({"provider": "proton", "action": action, "mode": "kernel",
                    "targetId": PROTON_ID, "endpoint": "203.0.113.20:51820"}),
            )
            .await;
        assert_eq!(s, 200, "{action}: {v}");
        let write = recv_timeout(&mut writes, action).await;
        assert_eq!(write.body["peer"]["endpoint"], "203.0.113.20:51820", "{action}");
        assert_eq!(write.body.get("check"), None, "{action}");
        assert_eq!(count(&h, "PUT", &format!("/tunnels/{SWAP_ID}")), 0, "{action}");
        assert_eq!(auto_row(&h, SWAP_ID).await["phase"], "idle", "{action}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B77: фоновый перевод туннеля ProtonVPN на новый ключ ждёт конца автоподмены. Мутация: ждать только
// операцию пользователя → `PUT` ProtonVPN раньше `PUT` автоподмены, красный.
#[tokio::test]
async fn proton_key_move_waits_for_auto() {
    let mut h = auto_module_with_proton("fv-auto-proton-move", true).await;
    let old_key = sample_acct("old", "tok-old", [92u8; 32]).public_key.clone();
    edit_disk(&h, |d| d["proton"]["oldKeys"] = json!([old_key]));
    core_set(&h, PROTON_ID, |t| t["publicKey"] = json!(old_key));
    let (_log, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
    *h.core_mode.lock().unwrap() = CoreMode::Refuses;
    h.fake.rule("PUT", "/tunnels/", 409, json!({"code": "conflict", "message": "занят"}));
    let m = h.started().await;
    h.wait_worker_pass(1).await;
    assert_eq!(count(&h, "PUT", &format!("/tunnels/{PROTON_ID}")), 1);

    *h.core_mode.lock().unwrap() = CoreMode::Live;
    h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    for state in ["stopped", "running"] {
        core_set(&h, PROTON_ID, |t| t["state"] = json!(state));
        changed(&h, PROTON_ID);
        wait_event_reason(&mut events, "tunnel_changed").await;
    }
    drop(open_gate(&gate).await);
    wait_event_reason(&mut events, "proton_tunnels_moved").await;
    let puts: Vec<String> =
        h.fake.requests().into_iter().filter(|r| r.method == "PUT").map(|r| r.path).collect();
    let [warp, proton] = [SWAP_ID, PROTON_ID].map(|id| format!("/tunnels/{id}"));
    assert_eq!(puts, [proton.clone(), warp, proton]);
    assert_eq!(m.stop().await, exit::OK);
}

// B49, B67: `getWarp` и его поток — только об операции пользователя: предложенный ему запасной сервер
// автоподмена не затирает, а «Отменить» её не останавливает. Мутация: отдавать последнюю операцию, чья бы
// она ни была / слать поток автоподмены / отменять любую → красный.
#[tokio::test]
async fn auto_keeps_user_result() {
    let h = auto_module("fv-auto-result", |_| true).await;
    let offer = scout_reject(THREE[1], "colo_excluded", 20, "DME");
    let log = install_scout_lines(&h, &[offer, scout_done(1)]);
    let m = h.started().await;
    let shown = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(shown["fallbackHit"]["endpoint"], THREE[1], "{shown}");

    let ran = scout_runs(&log).len();
    let (log, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
    let mut events = h.hits("POST", "/events");
    h.fake.emit(CoreEvent::Viewers { present: true });
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    assert_eq!(get_warp_state(&h).await, shown);
    assert_eq!(h.post("/api/m/freevpn/get-warp/stop", &json!({})).await.0, 200);
    drop(open_gate(&gate).await);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    assert_swapped(&auto_row(&h, SWAP_ID).await);
    assert_eq!((get_warp_state(&h).await, scout_runs(&log).len()), (shown, ran + 1));
    assert_eq!(m.stop().await, exit::OK);
    let streamed = h.fake.requests().iter().filter(|r| r.body["stream"] == STREAM_GET_WARP).count();
    assert_eq!(streamed, 0);
}

// B67: поиск занят пользователем — автоподмена ждёт следующей серии. Мутация: отменять ручной → красный.
#[tokio::test]
async fn user_run_blocks_auto() {
    let h = auto_module("fv-auto-busy", |_| true).await;
    let m = h.started().await;
    let run = start_stuck_search(&h, json!({"targetId": SWAP_ID})).await;
    let mut reads = h.hits("GET", "/tunnels");
    goes_down(&h, SWAP_ID);
    settled(&h, &mut reads, 2).await;
    // Второй запуск пользователя уступить место может только автоподмене, а не первому.
    assert_eq!(h.post("/api/m/freevpn/scan/start", &json!({})).await.0, 409);
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["runId"], &gw["running"]), (&json!(run), &json!(true)), "{gw}");
    let mut events = h.hits("POST", "/events");
    assert_eq!(h.post("/api/m/freevpn/get-warp/stop", &json!({})).await.0, 200);
    wait_event_reason(&mut events, "get_warp_finished").await;

    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    assert_eq!(scout_runs(&log)[0]["max_candidates"], 400);
    assert_eq!(m.stop().await, exit::OK);
}

// B48, B67, B69: запись уже у ядра — её не ждут и не отзывают: пользователю `409`. Ядро её приняло — в
// истории она есть, и итог ей ставит проверка, хотя операция отменена. Мутация: ждать ответа / не
// сверяться с историей → красный.
#[tokio::test]
async fn user_start_during_put_gets_busy() {
    let mut h = auto_module("fv-auto-put", |_| true).await;
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core.hold("PUT /tunnels");
    goes_down(&h, SWAP_ID);
    recv_timeout(&mut core.held, "PUT /tunnels").await;
    let start = json!({});
    let (s, v) = tokio::time::timeout(TEST_WAIT_TIMEOUT, h.post("/api/m/freevpn/get-warp/start", &start))
        .await
        .expect("запуск ждёт ответа ядра");
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{v}");
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    core.release.notify_one();
    wait_event_reason(&mut events, "apply_swap").await;
    assert_eq!(swap_items(&h)[0]["newEndpoint"], THREE[0]);
    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    check_event(&h, SWAP_ID, CheckEvent::Recovered);
    verdict_is(&h, &mut events, "works").await;
    assert_eq!(m.stop().await, exit::OK);
}
