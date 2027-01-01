//! Автоподмена у туннеля WARP, который пользователь завёл сам (B92).

use super::*;

const ADOPT: &str = "/api/m/freevpn/adopt";

/// Туннель WARP из файла: ключа у модуля нет, города проверки выбрал пользователь.
fn users_tunnel() -> Value {
    let mut t = own_warp_tunnel(OLD);
    t.as_object_mut().unwrap().remove("createdBy");
    t["publicKey"] = json!(old_account().public_key);
    t["check"]["settings"]["excludeColos"] = json!(["ARN"]);
    t
}

/// Ядро принимает и возвращает туннели (`MODULES.md` §1).
fn adopting(h: &H) {
    for (method, by) in [("POST", json!("freevpn")), ("DELETE", Value::Null)] {
        h.fake.rule(method, "/tunnels/", 204, Value::Null);
        let (list, fake) = (h.tunnels.clone(), h.fake.clone());
        h.fake.on(method, "/tunnels/", move |r| {
            let id = r.path["/tunnels/".len()..].strip_suffix("/adopt").unwrap();
            let mut list = list.lock().unwrap();
            let t = list.as_array_mut().unwrap().iter_mut().find(|t| t["id"] == id).unwrap();
            t["adoptedBy"] = by.clone();
            fake.rule("GET", "/tunnels", 200, list.clone());
            fake.emit(CoreEvent::TunnelChanged { id: id.parse().unwrap() });
        });
    }
}

/// Модуль, у ядра — туннель пользователя `SWAP_ID` и ещё `others`.
async fn users_module(name: &str, others: &[Value], answers: impl Fn(&str) -> bool + Send + Sync + 'static) -> H {
    let all = [&[users_tunnel()], others].concat();
    let mut h = gw_module_with(name, json!(all), answers).await;
    h.waits.connect = WAIT_SHORT;
    adopting(&h);
    h
}

async fn adopt(h: &H, id: &str, enabled: bool) -> (u16, Value) {
    h.post(ADOPT, &json!({"tunnelId": id, "enabled": enabled})).await
}

/// Принимает `SWAP_ID`; отдаёт строку автоподмены из ответа.
async fn adopted(h: &H) -> Value {
    let (s, v) = adopt(h, SWAP_ID, true).await;
    assert_eq!((s, &v["adopted"], &v["tunnelId"]), (200, &json!(true), &json!(SWAP_ID)), "{v}");
    v
}

/// Просьбы к ядру принять и вернуть.
fn asked(h: &H) -> [usize; 2] {
    let n = |method: &str| h.fake.requests().iter().filter(|r| r.method == method && r.path.ends_with("/adopt")).count();
    [n("POST"), n("DELETE")]
}

/// Модуль туннель не ведёт: ни в `/state`, ни в файле о нём ничего.
async fn assert_not_led(h: &H) {
    assert_eq!(autoswap_rows(h).await, Vec::<Value>::new());
    let d: ModuleData = h.disk();
    let kept = [d.owned.len(), d.places.len(), d.swaps.len(), d.masks.len(), d.autoswap_off.len()];
    assert_eq!(kept, [0; 5]);
    let target = h.target_of(SWAP_ID).await;
    assert_eq!((&target["owned"], target.get("adopted")), (&json!(false), None), "{target}");
}

// Принятый — свой: строка в `/state`, обрыв меняет ему сервер, и в записи — только сервер. Мутация: `owned`
// без `adoptedBy` / города проверки уходят с сервером / поиск не смотрит на города проверки → красный.
#[tokio::test]
async fn adopted_tunnel_gets_autoswap() {
    let h = users_module("fv-adopt", &[], |_| true).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    edit_disk(&h, |d| d["config"]["excludeColos"] = json!(["DME"]));
    let m = h.started().await;
    assert_not_led(&h).await;
    let row = adopted(&h).await;
    assert_eq!((&row["enabled"], &row["phase"], row.get("keyError")), (&json!(true), &json!("idle"), None), "{row}");
    assert_eq!(autoswap_rows(&h).await, [row]);
    let (_, state) = h.get("/api/m/freevpn/state").await;
    assert_eq!(state["owned"], json!([SWAP_ID]));
    let target = h.target_of(SWAP_ID).await;
    assert_eq!([&target["owned"], &target["adopted"], &target["protected"]], [&json!(true), &json!(true), &json!(false)]);

    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    assert_swapped(&auto_end(&h, &mut events).await);
    let [put] = put_bodies(&h).try_into().unwrap();
    let before = users_tunnel();
    let peer = json!({
        "publicKey": before["peer"]["publicKey"], "endpoint": THREE[0], "allowedIps": before["peer"]["allowedIps"],
        "persistentKeepalive": before["peer"]["persistentKeepalive"],
    });
    assert_eq!(put, json!({"peer": peer}));
    // Город, который проверка пользователя считает провалом, поиск тоже обходит.
    assert_eq!(scout_runs(&log)[0]["exclude_colos"], json!(["DME", "ARN"]));

    // Повтор: ядро второй раз не спрашивается, выключенная остаётся выключенной.
    assert_eq!(switch(&h, SWAP_ID, false).await.0, 200);
    let row = adopted(&h).await;
    assert_eq!((&row["enabled"], &row["total"], asked(&h)), (&json!(false), &json!(1), [1, 0]), "{row}");
    assert_eq!(m.stop().await, exit::OK);
}

// Не WARP, ProtonVPN и созданный модулем не принимаются, созданный — и не возвращается; ядро не спрошено.
#[tokio::test]
async fn adopting_needs_warp_made_by_user() {
    let h = autoswap_proton::proton_module("fv-adopt-what", |_| true).await;
    adopting(&h);
    core_set(&h, SWAP_ID, |t| t["createdBy"] = Value::Null);
    let mut plain = tunnel_json("t-plnaaa", "Дом", OLD, None);
    plain["peer"]["publicKey"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=");
    with_tunnel(&h, plain);
    with_tunnel(&h, tunnel_json("t-ownaaa", "WARP", OLD, Some("freevpn")));
    let m = h.started().await;
    for (id, enabled, want) in [
        (SWAP_ID, true, (400, "freevpn.invalid_input")),
        ("t-plnaaa", true, (400, "freevpn.invalid_input")),
        ("t-ownaaa", true, (400, "freevpn.invalid_input")),
        ("t-ownaaa", false, (400, "freevpn.invalid_input")),
        ("t-nosuch", true, (404, "freevpn.tunnel_gone")),
        ("t-nosuch", false, (404, "freevpn.tunnel_gone")),
    ] {
        let (s, v) = adopt(&h, id, enabled).await;
        assert_eq!((s, v["code"].as_str().unwrap()), want, "{id} {enabled}: {v}");
    }
    assert_eq!(adopt(&h, "t-plnaaa", false).await, (200, json!({})));
    assert_eq!(asked(&h), [0, 0]);
    assert_eq!(m.stop().await, exit::OK);
}

// Туннель ведёт другой модуль: его имя — в ответе, регистрации ради отказа нет.
#[tokio::test]
async fn tunnel_of_another_module_is_refused() {
    let mut h = users_module("fv-adopt-held", &[], |_| true).await;
    let fetch = registrar(&mut h);
    busy_primary(&h);
    core_set(&h, SWAP_ID, |t| t["adoptedBy"] = json!("shoes"));
    let body = json!({"code": "conflict", "message": "туннелем управляет shoes", "details": {"holder": "shoes"}});
    h.fake.rule("POST", "/tunnels/", 409, body);
    let m = h.started().await;
    let (s, v) = adopt(&h, SWAP_ID, true).await;
    assert_eq!((s, &v["code"], &v["details"]), (409, &json!("freevpn.conflict"), &json!({"holder": "shoes"})), "{v}");
    assert_eq!(reg_calls(&fetch), 0);
    assert_eq!(m.stop().await, exit::OK);
}

/// Основной ключ занят своим туннелем, отдельного для поиска нет.
fn busy_primary(h: &H) {
    let mut own = own_warp_tunnel("162.159.192.9:2408");
    own["id"] = json!("t-ownaaa");
    with_tunnel(h, own);
    edit_disk(h, |d| {
        d.as_object_mut().unwrap().remove("scanAccount");
    });
}

// Ответ ядра потерян: решает, чей туннель на самом деле.
#[tokio::test]
async fn lost_answer_is_read_back() {
    let h = users_module("fv-adopt-lost", &[], |_| true).await;
    let m = h.started().await;
    let lost = json!({"code": "internal", "message": "сбой"});
    h.fake.rule("POST", "/tunnels/", 502, lost.clone());
    adopted(&h).await;
    h.fake.rule("DELETE", "/tunnels/", 502, lost.clone());
    assert_eq!(adopt(&h, SWAP_ID, false).await, (200, json!({})));
    assert_not_led(&h).await;
    assert_eq!(m.stop().await, exit::OK);

    let h = gw_module("fv-adopt-lost-no", json!([users_tunnel()])).await;
    h.fake.rule("POST", "/tunnels/", 502, lost);
    let m = h.started().await;
    let (s, v) = adopt(&h, SWAP_ID, true).await;
    assert_eq!((s, &v["code"]), (502, &json!("freevpn.tunnels_unavailable")), "{v}");
    assert_not_led(&h).await;
    assert_eq!(m.stop().await, exit::OK);
}

// Возврат: сервер, поставленный модулем, остаётся, история забыта, новый обрыв поиска не начинает. Мутация:
// возврат шлёт `PUT` / файл не чистится → красный.
#[tokio::test]
async fn release_keeps_the_server() {
    let h = users_module("fv-release", &[], |_| true).await;
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    adopted(&h).await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    assert_swapped(&auto_end(&h, &mut events).await);
    assert!(h.disk::<ModuleData>().places.contains_key(SWAP_ID));
    assert_eq!(switch(&h, SWAP_ID, false).await.0, 200);

    assert_eq!(adopt(&h, SWAP_ID, false).await, (200, json!({})));
    assert_not_led(&h).await;
    searches(&mut events);
    let mut reads = h.hits("GET", "/tunnels");
    goes_down(&h, SWAP_ID);
    settled(&h, &mut reads, 1).await;
    assert_eq!((searches(&mut events), asked(&h)), (0, [1, 1]));
    assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0]]));
    assert_eq!(h.tunnels.lock().unwrap()[0]["peer"]["endpoint"], THREE[0]);

    // Непринятому — тот же ответ, ядро не спрошено; принятый снова — с чистого листа.
    assert_eq!(adopt(&h, SWAP_ID, false).await, (200, json!({})));
    assert_eq!(asked(&h), [1, 1]);
    let row = adopted(&h).await;
    assert_eq!((&row["enabled"], &row["total"]), (&json!(true), &json!(0)), "{row}");
    assert_eq!(m.stop().await, exit::OK);
}

// Поиск автоподмены возврат отменяет, операцию человека — нет. Мутация: без уступки поиска / без проверки
// занятости → красный.
#[tokio::test]
async fn release_cancels_running_search() {
    let h = users_module("fv-release-run", &[], |_| true).await;
    let m = h.started().await;
    adopted(&h).await;
    start_stuck_search(&h, json!({"targetId": SWAP_ID})).await;
    let (s, v) = adopt(&h, SWAP_ID, false).await;
    assert_eq!((s, &v["code"], asked(&h)), (409, &json!("freevpn.scanner_busy"), [1, 0]), "{v}");
    assert_eq!(h.post("/api/m/freevpn/get-warp/stop", &json!({})).await.0, 200);

    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    phase_is(&h, &mut events, SWAP_ID, "running").await;
    assert_eq!(adopt(&h, SWAP_ID, false).await, (200, json!({})));
    assert_not_led(&h).await;
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B68: три сервера молчат с ключом туннеля, а чужим отвечали, — ключ всё равно остаётся. Мутация: новый
// ключ без оглядки на принятие → красный.
#[tokio::test]
async fn adopted_tunnel_never_gets_a_key() {
    let mut h = users_module("fv-adopt-key", &[], |_| true).await;
    *h.dead_key.lock().unwrap() = old_account().public_key.clone();
    let fetch = registrar(&mut h);
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    adopted(&h).await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.not_connected", "{row}");
    assert_eq!(put_bodies(&h).len(), 3);
    // Следующий поиск того же обрыва — тоже без ключа.
    search_after_sparse(&h, &mut events).await;
    assert!(put_bodies(&h).len() > 3);
    assert_eq!((reg_calls(&fetch), key_puts(&h)), (0, vec![]));
    assert_eq!(h.disk::<ModuleData>().renewed_keys.len(), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B65: города проверки принятого не меняются ни сведением, ни настройкой; своему туннелю — меняются. Мутация:
// сверка не пропускает принятый → красный.
#[tokio::test]
async fn adopted_check_is_not_touched() {
    let mut own = own_warp_tunnel("162.159.192.9:2408");
    own["id"] = json!("t-ownaaa");
    let h = users_module("fv-adopt-check", &[own], |_| true).await;
    let m = h.started().await;
    adopted(&h).await;
    // Место сервера известно: город, который пользователь не исключал.
    let (s, v) = h.post("/api/m/freevpn/apply", &swap_to(THREE[0], "FRA")).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = h.post("/api/m/freevpn/config", &json!({"excludeColos": ["AMS"]})).await;
    assert_eq!(s, 200, "{v}");
    let checks: Vec<String> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "PUT" && !r.body["check"].is_null())
        .map(|r| r.path)
        .collect();
    assert_eq!(checks, ["/tunnels/t-ownaaa"]);
    assert_eq!(m.stop().await, exit::OK);
}

// Запасной ключ заводится вместе с принятием — кодом ручного поиска. Cloudflare отказал — туннель принят, но
// поиск ждёт; повтор ключ получает. Мутация: ключ не заводится → красный.
#[tokio::test]
async fn search_without_free_key_waits() {
    let mut h = users_module("fv-adopt-spare", &[], |_| true).await;
    busy_primary(&h);
    let open = Arc::new(AtomicBool::new(false));
    let answers = open.clone();
    let fetch = FetchServer::install(&mut h, move |_| {
        if answers.load(Ordering::SeqCst) { (200, reg_ok_json(NEW, "tok-new")) } else { (500, String::new()) }
    });
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let row = adopted(&h).await;
    assert_eq!(row["keyError"]["code"], "freevpn.key_in_use", "{row}");
    assert!(!row["keyError"]["message"].as_str().unwrap().is_empty());
    let asked_for_key = reg_calls(&fetch);
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.key_in_use", "{row}");
    assert_eq!((scout_runs_or_none(&log), reg_calls(&fetch)), (0, asked_for_key));

    open.store(true, Ordering::SeqCst);
    let row = adopted(&h).await;
    assert_eq!((row.get("keyError"), asked(&h)), (None, [1, 0]), "{row}");
    assert_eq!(h.disk::<ModuleData>().scan_account.unwrap().id, NEW);
    assert_eq!(m.stop().await, exit::OK);
}

// Аккаунта ещё нет: туннель принят, причина названа. Мутация: отказ ключа отменяет принятие → красный.
#[tokio::test]
async fn adopting_without_account_says_so() {
    let h = users_module("fv-adopt-noacct", &[], |_| true).await;
    edit_disk(&h, |d| d.as_object_mut().unwrap().retain(|k, _| !["account", "scanAccount"].contains(&k.as_str())));
    let m = h.started().await;
    let row = adopted(&h).await;
    assert_eq!(row["keyError"]["code"], "freevpn.no_account", "{row}");
    assert_eq!(m.stop().await, exit::OK);
}

// Ядро приняло, а файл не записался: следующее сведение доводит до конца.
#[tokio::test]
async fn adoption_survives_lost_file_write() {
    let h = users_module("fv-adopt-disk", &[], |_| true).await;
    let m = h.started().await;
    post_unsaved(&h, ADOPT, &json!({"tunnelId": SWAP_ID, "enabled": true})).await;
    assert_eq!(asked(&h), [1, 0]);
    let mut events = h.hits("POST", "/events");
    changed(&h, SWAP_ID);
    wait_event_reason(&mut events, "tunnel_changed").await;
    assert_eq!(h.disk::<ModuleData>().owned, [SWAP_ID]);
    assert_eq!(auto_row(&h, SWAP_ID).await["adopted"], true);
    assert_eq!(m.stop().await, exit::OK);
}

// B42: ключ единственного своего туннеля ручному скану одалживается, принятого — нет. Мутация: скан не
// смотрит, принят ли владелец ключа → красный.
#[tokio::test]
async fn adopted_key_is_not_borrowed_by_scan() {
    for (name, own) in [("fv-adopt-scan", false), ("fv-own-scan", true)] {
        let mut h = users_module(name, &[], |_| true).await;
        // Туннель заведён из файла, который модуль сам и отдал: ключ — основного аккаунта.
        core_set(&h, SWAP_ID, |t| {
            t["publicKey"] = own_warp_tunnel(OLD)["publicKey"].clone();
            t[if own { "createdBy" } else { "adoptedBy" }] = json!("freevpn");
        });
        edit_disk(&h, |d| {
            d.as_object_mut().unwrap().remove("scanAccount");
        });
        FetchServer::install(&mut h, |_| (500, String::new()));
        let log = install_scout_lines(&h, &[scout_done(400)]);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        let (s, v) = h.post("/api/m/freevpn/scan/start", &json!({})).await;
        if own {
            assert_eq!(s, 200, "{v}");
            wait_event_reason(&mut events, "scan_finished").await;
        } else {
            assert_eq!((s, &v["code"]), (409, &json!("freevpn.key_in_use")), "{v}");
        }
        assert_eq!(scout_runs_or_none(&log), usize::from(own));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// Ядро говорит «не принят», файл — «свой» (сброс, копия настроек): модуль туннель не ведёт и не трогает.
// Мутация: `owned` верит файлу / файл не сверяется с ядром → красный.
#[tokio::test]
async fn core_says_who_leads_not_the_file() {
    let h = users_module("fv-adopt-file", &[], |_| true).await;
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    edit_disk(&h, |d| {
        d["owned"] = json!([SWAP_ID]);
        d["places"] = json!({SWAP_ID: unknown_place(OLD)});
        d["autoswapOff"] = json!([SWAP_ID]);
    });
    let m = h.started().await;
    assert_not_led(&h).await;

    // Возвращён мимо модуля, и сведения ещё не было: файл и память говорят «свой».
    adopted(&h).await;
    core_set(&h, SWAP_ID, |t| t["adoptedBy"] = Value::Null);
    assert_eq!(h.disk::<ModuleData>().owned, [SWAP_ID]);
    for (path, body) in [
        ("apply", swap_to(THREE[0], "FRA")),
        ("masking", masking::own_dns()),
    ] {
        let (s, v) = h.post(&format!("/api/m/freevpn/{path}"), &body).await;
        assert_eq!((s, &v["code"]), (403, &json!("freevpn.not_owned")), "{path}: {v}");
    }
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(gw["errorCode"], "freevpn.not_owned", "{gw}");
    let mut reads = h.hits("GET", "/tunnels");
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    settled(&h, &mut reads, 1).await;
    assert_eq!((searches(&mut events), put_bodies(&h)), (0, vec![]));
    changed(&h, SWAP_ID);
    wait_event_reason(&mut events, "tunnel_changed").await;
    assert_not_led(&h).await;
    assert_eq!(m.stop().await, exit::OK);
}

// Действия человека принятому доступны, как своему: маскировка и выбранный сервер.
#[tokio::test]
async fn user_changes_masking_and_server_of_adopted() {
    let h = users_module("fv-adopt-user", &[], |_| true).await;
    let m = h.started().await;
    adopted(&h).await;
    let (s, v) = h.post("/api/m/freevpn/masking", &masking::own_dns()).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = h.post("/api/m/freevpn/apply", &swap_to(THREE[1], "HEL")).await;
    assert_eq!(s, 200, "{v}");
    let puts = put_bodies(&h);
    assert_eq!((puts.len(), &puts[0]["interface"]["awg"]["jc"]), (2, &json!(11)), "{puts:?}");
    assert!(puts.iter().all(|p| p.get("check").is_none() && p["interface"].get("privateKey").is_none()), "{puts:?}");
    assert_eq!(auto_row(&h, SWAP_ID).await["swaps"][0]["newEndpoint"], THREE[1]);
    assert_eq!(m.stop().await, exit::OK);
}

// Поиск обходит и города, которые бракует проверка принятого, — только проверка WARP и только без списка в
// запросе. Мутация: не смотреть способ проверки / города принятого не добавлять → красный.
#[tokio::test]
async fn search_skips_cities_the_users_check_rejects() {
    for (method, own_list, want) in [
        ("warp", None, json!(["DME", "ARN"])),
        ("http", None, json!(["DME"])),
        ("icmp", None, json!(["DME"])),
        ("warp", Some("AMS"), json!(["AMS"])),
    ] {
        let h = users_module(&format!("fv-adopt-city-{method}-{}", own_list.is_some()), &[], |_| true).await;
        core_set(&h, SWAP_ID, |t| t["check"]["settings"]["method"] = json!(method));
        edit_disk(&h, |d| d["config"]["excludeColos"] = json!(["DME"]));
        let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
        let m = h.started().await;
        adopted(&h).await;
        let mut body = json!({"targetId": SWAP_ID});
        if let Some(city) = own_list {
            body["excludeColos"] = json!([city]);
        }
        let gw = run_get_warp(&h, body).await;
        assert_eq!(gw["stage"], "done", "{gw}");
        assert_eq!(scout_runs(&log)[0]["exclude_colos"], want, "{method}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// Незавершённое создание узнаётся по ключу: другой туннель модуля чужой регистрации не получает, а свой —
// получает, даже если сведение уже внесло его в `owned`. Мутация: ключ не сверяется / исключать и `owned` →
// красный.
#[tokio::test]
async fn pending_create_is_matched_by_key() {
    for (name, same, listed) in
        [("fv-pend-other", false, false), ("fv-pend-same", true, false), ("fv-pend-listed", true, true)]
    {
        let h = gw_module(name, json!([own_warp_tunnel(OLD)])).await;
        let draft = old_account();
        if same {
            core_set(&h, SWAP_ID, |t| t["publicKey"] = json!(draft.public_key));
        }
        edit_disk(&h, |d| {
            d["pendingCreate"] = serde_json::to_value(PendingCreate { account: draft, temp_created: same }).unwrap();
            if listed {
                d["owned"] = json!([SWAP_ID]);
            }
        });
        let m = h.started().await;
        let d: ModuleData = h.disk();
        assert_eq!(d.pending_retire.len(), 0, "{name}");
        assert_eq!((d.pending_create.is_none(), d.tunnel_accounts.len()), (true, usize::from(same)), "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// Пользователь перевёл принятый туннель с WARP на другое: модуль его не ведёт, вернуть его можно. Мутация:
// вести всё, что принято → красный.
#[tokio::test]
async fn adopted_turned_into_another_service_is_left_alone() {
    let h = users_module("fv-adopt-turned", &[], |_| true).await;
    let m = h.started().await;
    adopted(&h).await;
    let mut events = h.hits("POST", "/events");
    core_set(&h, SWAP_ID, |t| t["peer"]["publicKey"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="));
    changed(&h, SWAP_ID);
    wait_event_reason(&mut events, "tunnel_changed").await;
    assert_not_led(&h).await;
    assert_eq!(adopt(&h, SWAP_ID, false).await, (200, json!({})));
    assert_eq!(asked(&h), [1, 1]);
    assert_eq!(m.stop().await, exit::OK);
}
