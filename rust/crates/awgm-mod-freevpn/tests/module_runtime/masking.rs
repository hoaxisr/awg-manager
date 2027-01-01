//! `POST /masking` (B90): туннелю и в настройки.

use super::*;
use super::autoswap_proton::proton_module;

const OTHER_ID: &str = "t-mskbbb";

/// Запрос с маскировкой человека.
fn own_dns() -> Value {
    json!({"tunnelId": SWAP_ID, "awg": {"signatureProfile": "dns", "jc": 11, "jmin": 20, "jmax": 60, "i1": "",
        "timingJitter": false, "contentPadding": "", "randomTrailers": false, "disableCookies": true}})
}

async fn mask(h: &H, body: &Value) -> (u16, Value) {
    h.post("/api/m/freevpn/masking", body).await
}

/// Каждому запросу — свой отказ; ни туннель, ни файл не тронуты.
async fn assert_refused(h: &H, cases: &[(Value, (u16, &str))]) {
    let before = h.disk::<Value>();
    for (body, want) in cases {
        let (s, v) = mask(h, body).await;
        assert_eq!((s, v["code"].as_str().unwrap()), *want, "{body}: {v}");
    }
    assert_eq!((count(h, "PUT", "/tunnels"), h.disk::<Value>()), (0, before));
}

/// Маскировка туннеля, какой её видит страница.
async fn source(h: &H, id: &str) -> Value {
    let (s, v) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s, 200, "{v}");
    v["obfuscationSources"].as_array().unwrap().iter().find(|t| t["id"] == id).unwrap().clone()
}

/// Запускает подбор вида `kind` и отдаёт его итог.
async fn find_junk(h: &H, kind: &str) -> Value {
    let mut events = h.hits("POST", "/events");
    let (s, v) = h.post("/api/m/freevpn/find-junk/start", &json!({"i1Profile": kind, "maxAttempts": 2})).await;
    assert_eq!(s, 200, "{v}");
    wait_event_reason(&mut events, "find_junk_finished").await;
    junk_state(h).await
}

/// Туннелю — маскировка, собранная модулем: страница называет её подобранной.
async fn apply_quic(h: &H, id: &str, endpoint: &str) {
    let body = json!({"action": "swap", "targetId": id, "endpoint": endpoint, "awg": {"signatureProfile": "quic_initial"}});
    let (s, v) = h.post("/api/m/freevpn/apply", &body).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(source(h, id).await["generated"], true);
}

fn saved(h: &H) -> Value {
    h.disk::<Value>()["config"]["awg"].clone()
}

fn core_awg(h: &H) -> Value {
    h.tunnels.lock().unwrap()[0]["interface"]["awg"].clone()
}

async fn junk_state(h: &H) -> Value {
    h.get("/api/m/freevpn/state").await.1["findJunk"].clone()
}

#[tokio::test]
async fn masking_goes_to_tunnel_and_settings() {
    let h = gw_module("fv-mask-both", json!([own_warp_tunnel(OLD)])).await;
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");

    let (s, v) = mask(&h, &own_dns()).await;

    assert_eq!(s, 200, "{v}");
    wait_event_reason(&mut events, "masking_saved").await;
    let put = &put_bodies(&h)[0];
    let awg = &put["interface"]["awg"];
    assert_eq!(
        (&awg["jc"], &awg["jmin"], &awg["jmax"], &awg["disableCookies"]),
        (&json!(11), &json!(20), &json!(60), &json!(true))
    );
    assert!(!awg["i1"].as_str().unwrap().is_empty());
    assert_eq!((&put["peer"]["endpoint"], put.get("name")), (&json!(OLD), None));
    assert_eq!((&v["awg"], &v["awg"]["i1"], &v["awg"]["jc"]), (&saved(&h), &awg["i1"], &json!(11)));
    assert_eq!(swap_items(&h), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn refused_tunnel_keeps_settings() {
    let h = gw_module("fv-mask-refused", json!([own_warp_tunnel(OLD)])).await;
    let m = h.started().await;
    *h.core_mode.lock().unwrap() = CoreMode::Refuses;
    h.fake.rule("PUT", "/tunnels/", 400, json!({"code": "invalid_input", "message": "нет"}));
    let before = h.disk::<Value>();

    let (s, v) = mask(&h, &own_dns()).await;

    assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.router_refused")), "{v}");
    assert_eq!(h.disk::<Value>(), before);
    assert_eq!(m.stop().await, exit::OK);
}

// Туннель уже получил маскировку, а настройки не записались: повтор доводит до конца.
#[tokio::test]
async fn unsaved_settings_are_told_and_repeated() {
    let h = gw_module("fv-mask-disk", json!([own_warp_tunnel(OLD)])).await;
    let m = h.started().await;
    let dir = h.data().parent().unwrap().to_owned();
    let mode = |mode| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    let (s, v) = mask(&h, &own_dns()).await;
    mode(0o700);
    assert_eq!((s, v["code"].as_str()), (500, Some("freevpn.storage_error")), "{v}");
    assert_eq!(core_awg(&h)["jc"], 11);
    assert_eq!(mask(&h, &own_dns()).await.0, 200);
    assert_eq!(saved(&h)["i1"], core_awg(&h)["i1"]);
    assert_eq!(m.stop().await, exit::OK);
}

// Вид сигнатуры ядро не хранит: страница обязана узнать в маскировке туннеля ту, что в настройках, иначе
// перед сменой сервера спросит о ней как о чужой.
#[tokio::test]
async fn manual_masking_is_users() {
    let h = gw_module("fv-mask-users", json!([own_warp_tunnel(OLD)])).await;
    let m = h.started().await;
    apply_quic(&h, SWAP_ID, OLD).await;

    for jc in [11, 0] {
        let mut body = own_dns();
        body["awg"]["jc"] = json!(jc);
        assert_eq!(mask(&h, &body).await.0, 200);
        let shown = source(&h, SWAP_ID).await;
        assert_eq!((&shown["generated"], &shown["awg"]), (&json!(false), &saved(&h)), "{jc}");
        assert_eq!(shown["awg"]["signatureProfile"], "dns");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// В настройках вид с ещё не собранной сигнатурой: у туннеля без сигнатуры его нет, хотя мусор тот же.
#[tokio::test]
async fn unbuilt_settings_are_not_the_tunnels_masking() {
    let mut bare = own_warp_tunnel(OLD);
    let awg = bare["interface"]["awg"].as_object_mut().unwrap();
    awg.insert("jc".to_owned(), json!(10));
    awg.remove("i1");
    let h = gw_module("fv-mask-bare", json!([bare])).await;
    let m = h.started().await;
    assert_eq!((&saved(&h)["jc"], &saved(&h)["signatureProfile"]), (&json!(10), &json!("quic_initial")));
    assert_eq!(source(&h, SWAP_ID).await["awg"]["signatureProfile"], "none");
    assert_eq!(m.stop().await, exit::OK);
}

// Поля AWG 3.x у подобранной — от туннеля, а не из настроек.
#[tokio::test]
async fn picked_masking_is_generated_and_keeps_tunnel_awg3() {
    let h = gw_module("fv-mask-picked", json!([own_warp_tunnel(OLD)])).await;
    core_set(&h, SWAP_ID, |t| {
        t["interface"]["awg"]["randomTrailers"] = json!(true);
        t["interface"]["awg"]["contentPaddingAddition"] = json!("1-9");
    });
    edit_disk(&h, |d| d["config"]["awg"]["disableCookies"] = json!(true));
    install_scout_lines(&h, &[scout_hit(OLD, 20, "FRA", "DE"), scout_done(100)]);
    let m = h.started().await;
    let run = find_junk(&h, "auto").await;
    assert_eq!((&run["best"]["attempt"], run["attempts"].as_array().unwrap().len()), (&json!(1), 2), "{run}");

    // Названная попытка, потом лучшая.
    for (body, n) in [
        (json!({"tunnelId": SWAP_ID, "runId": run["runId"], "attempt": 2}), 1),
        (json!({"tunnelId": SWAP_ID, "runId": run["runId"]}), 0),
    ] {
        let (s, v) = mask(&h, &body).await;
        assert_eq!(s, 200, "{v}");
        let (tried, put) = (&run["attempts"][n]["awg"], core_awg(&h));
        assert_eq!((&put["i1"], &put["jc"], &put["jmin"]), (&tried["i1"], &tried["jc"], &tried["jmin"]));
        assert_eq!((&put["randomTrailers"], &put["contentPaddingAddition"]), (&json!(true), &json!("1-9")));
        assert_ne!(put["disableCookies"], true);
        let shown = source(&h, SWAP_ID).await;
        assert_eq!((&shown["generated"], &shown["awg"]), (&json!(true), &saved(&h)));
        let junk = junk_state(&h).await;
        assert_eq!((&junk["applied"], &junk["appliedAttempt"]), (&json!(true), &json!(n + 1)));
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B90: подбирали мусор к своей сигнатуре — восстановить её модуль не сможет, и маскировка остаётся своей.
#[tokio::test]
async fn picked_junk_for_own_signature_is_users() {
    let h = gw_module("fv-mask-custom", json!([own_warp_tunnel(OLD)])).await;
    install_scout_lines(&h, &[scout_hit(OLD, 20, "FRA", "DE"), scout_done(100)]);
    edit_disk(&h, |d| {
        d["config"]["awg"]["signatureProfile"] = json!("custom");
        d["config"]["awg"]["i1"] = json!("<b 0x01>");
    });
    let m = h.started().await;
    apply_quic(&h, SWAP_ID, OLD).await;
    let run = find_junk(&h, "custom").await;
    let (s, v) = mask(&h, &json!({"tunnelId": SWAP_ID, "runId": run["runId"]})).await;
    assert_eq!((s, core_awg(&h)["i1"].as_str()), (200, Some("<b 0x01>")), "{v}");
    assert_eq!(source(&h, SWAP_ID).await["generated"], false);
    assert_eq!(m.stop().await, exit::OK);
}

// B47: «Найти другой сервер» ставит туннелю ту же маскировку, с которой искал, — своей она быть не перестаёт.
// Собранная модулем собранной и остаётся.
#[tokio::test]
async fn search_does_not_take_over_the_masking() {
    for own in [true, false] {
        let h = gw_module(&format!("fv-mask-search-{own}"), json!([own_warp_tunnel(OLD)])).await;
        install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
        let m = h.started().await;
        if own {
            assert_eq!(mask(&h, &own_dns()).await.0, 200);
        } else {
            apply_quic(&h, SWAP_ID, OLD).await;
        }
        let before = source(&h, SWAP_ID).await;

        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;

        assert_eq!((&gw["stage"], put_bodies(&h).len()), (&json!("done"), 2), "{gw}");
        assert_eq!(h.tunnels.lock().unwrap()[0]["peer"]["endpoint"], THREE[0]);
        let after = source(&h, SWAP_ID).await;
        assert_eq!(after["generated"], !own, "{after}");
        if own {
            assert_eq!(after["awg"], before["awg"]);
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

#[tokio::test]
async fn disabled_tunnel_stays_disabled() {
    let mut off = own_warp_tunnel(OLD);
    off["enabled"] = json!(false);
    let h = gw_module("fv-mask-off", json!([off])).await;
    let m = h.started().await;
    assert_eq!(mask(&h, &own_dns()).await.0, 200);
    assert_eq!((put_bodies(&h)[0].get("enabled"), core_awg(&h)["jc"].as_u64()), (None, Some(11)));
    assert_eq!(h.tunnels.lock().unwrap()[0]["enabled"], false);
    assert_eq!(m.stop().await, exit::OK);
}

// Свой, но ProtonVPN: маскировка WARP не для него.
#[tokio::test]
async fn proton_tunnel_is_refused() {
    let h = proton_module("fv-mask-proton", |_| true).await;
    let m = h.started().await;
    assert_refused(&h, &[(own_dns(), (403, "freevpn.not_owned"))]).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B41: сервер прежний, поэтому исход говорит маскировка.
#[tokio::test]
async fn lost_answer_is_settled_by_the_masking() {
    for (outcome, want) in [
        ("applied", (200, Value::Null)),
        ("refused", (502, json!("freevpn.tunnels_unavailable"))),
        ("silent", (502, json!("freevpn.outcome_unknown"))),
        // Тем временем маскировку сменил кто-то ещё.
        ("edited", (502, json!("freevpn.outcome_unknown"))),
    ] {
        let h = gw_module(&format!("fv-mask-lost-{outcome}"), json!([own_warp_tunnel(OLD)])).await;
        put_answers_5xx(&h, if outcome == "edited" { "applied" } else { outcome });
        if outcome == "edited" {
            let fake = h.fake.clone();
            h.fake.on("PUT", "/tunnels/", move |_| {
                let mut t = own_warp_tunnel(OLD);
                t["interface"]["awg"]["jc"] = json!(77);
                fake.rule("GET", "/tunnels", 200, json!([t]));
            });
        }
        let m = h.started().await;
        let before = saved(&h);

        let (s, v) = mask(&h, &own_dns()).await;

        assert_eq!((s, v["code"].clone()), want, "{outcome}: {v}");
        assert_eq!(count(&h, "PUT", "/tunnels"), 1, "{outcome}");
        if s == 200 {
            assert_eq!((&saved(&h)["i1"], &saved(&h)["jc"]), (&core_awg(&h)["i1"], &json!(11)));
        } else {
            assert_eq!(saved(&h), before, "{outcome}");
        }
        if want.1 == "freevpn.outcome_unknown" {
            assert!(v["message"].as_str().unwrap().contains("новая маскировка"), "{v}");
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

#[tokio::test]
async fn other_warp_keeps_its_masking() {
    const OTHER: &str = "162.159.192.2:2408";
    let mut other = own_warp_tunnel(OTHER);
    other["id"] = json!(OTHER_ID);
    let h = gw_module("fv-mask-other", json!([own_warp_tunnel(OLD), other])).await;
    let m = h.started().await;
    apply_quic(&h, OTHER_ID, OTHER).await;
    let before = source(&h, OTHER_ID).await;

    assert_eq!(mask(&h, &own_dns()).await.0, 200);

    assert_eq!(source(&h, OTHER_ID).await, before);
    assert_eq!(core_awg(&h)["jc"], 11);
    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn foreign_tunnel_and_bad_request_are_refused() {
    let foreign = tunnel_json(OTHER_ID, "Чужой", "162.159.192.9:2408", None);
    let h = gw_module("fv-mask-foreign", json!([own_warp_tunnel(OLD), foreign])).await;
    let m = h.started().await;
    let awg = own_dns()["awg"].clone();
    assert_refused(&h, &[
        (json!({"tunnelId": OTHER_ID, "awg": awg}), (403, "freevpn.not_owned")),
        (json!({"tunnelId": "t-gonexx", "awg": awg}), (404, "freevpn.tunnel_gone")),
        (json!({"tunnelId": SWAP_ID}), (400, "freevpn.invalid_input")),
        (json!({"tunnelId": SWAP_ID, "awg": awg, "runId": 1}), (400, "freevpn.invalid_input")),
        (json!({"tunnelId": SWAP_ID, "awg": awg, "attempt": 1}), (400, "freevpn.invalid_input")),
        (json!({"tunnelId": SWAP_ID, "awg": {"signatureProfile": "stun"}}), (400, "freevpn.invalid_input")),
        (json!({"tunnelId": SWAP_ID, "runId": 9}), (409, "freevpn.run_id_mismatch")),
    ])
    .await;
    assert_eq!(m.stop().await, exit::OK);
}

// В карточке туннеля вместо адреса может стоять имя: маскировка меняется, сервер остаётся.
#[tokio::test]
async fn server_given_by_name_stays() {
    const NAME: &str = "engage.cloudflareclient.com:2408";
    let h = H::new("fv-mask-name").await;
    h.fake.rule("GET", "/tunnels", 200, json!([tunnel_json(SWAP_ID, "WARP", NAME, Some("freevpn"))]));
    h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
    let m = h.started().await;
    let (s, v) = mask(&h, &own_dns()).await;
    assert_eq!(s, 200, "{v}");
    // Раньше ушло сведение пропускаемых городов: места у этого сервера нет.
    assert_eq!(put_bodies(&h).last().unwrap()["peer"]["endpoint"], NAME);
    assert_eq!(swap_items(&h), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B68: автоподмена ищет с маскировкой туннеля — с той, что сохранили.
#[tokio::test]
async fn auto_search_starts_with_saved_masking() {
    let h = auto_module("fv-mask-auto", |_| true).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    assert_eq!(mask(&h, &own_dns()).await.0, 200);
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_mask_of_run(&put_bodies(&h)[0], &scout_runs(&log)[0]);
    assert_eq!(m.stop().await, exit::OK);
}
