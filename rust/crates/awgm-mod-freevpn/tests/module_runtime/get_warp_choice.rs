//! Выбор сервера и маскировки, имя и адрес туннеля.

use super::*;

// B26, B47: сигнатура, с которой искали, у туннеля та же, байт в байт; в настройках остаётся
// профиль, а не готовый пакет, поэтому следующему туннелю соберётся своя.
#[tokio::test]
async fn get_warp_search_and_tunnel_share_one_generated_signature() {
    let h = gw_module("fv-gw-one-sig", json!([])).await;
    let log = install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut creates = h.hits("POST", "/tunnels");
    let mut used = Vec::new();
    for run in 0..2 {
        // Ключ свободен: прежний туннель удалён.
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
        assert_eq!(gw["stage"], "done", "{gw}");
        let searched = scout_runs(&log)[run]["awg"]["i"][0].as_str().unwrap().to_owned();
        assert_eq!(searched.len(), 2400, "QUIC Initial — 1200 байт");
        let i1 = format!("<b 0x{searched}>");
        let create = recv_timeout(&mut creates, "POST /tunnels").await;
        assert_eq!(create.body["interface"]["awg"]["i1"], i1);
        assert_eq!(gw["selectedAwg"]["i1"], i1);
        used.push(searched);
    }
    assert_ne!(used[0], used[1]);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["config"]["awg"]["signatureProfile"], "quic_initial");
    assert!(st["config"]["awg"].get("i1").is_none(), "{st}");
    assert_eq!(m.stop().await, exit::OK);
}

// B28, B47: единичные ответы — не рабочая маскировка: подбор идёт дальше и кончается на первой, с
// которой отвечает хотя бы пятая часть. Ответившим считается и сервер, отброшенный после
// рукопожатия (`ping_ms: -1` у `no_ping`), но не `socket_error`. Сервер, запасные и сохранённая
// маскировка — от неё же.
#[tokio::test]
async fn get_warp_leaked_answers_do_not_win_over_working_mask() {
    let h = gw_module("fv-gw-leak", json!([])).await;
    let mut leaked = vec![scout_hit("162.159.192.1:2408", 1, "ARN", "SE")];
    leaked.extend((0..30).map(|i| scout_reject(&format!("8.6.112.{i}:500"), "socket_error", 0, "")));
    leaked.push(scout_done(100));
    let mut working = vec![
        scout_hit("162.159.193.7:2408", 40, "FRA", "DE"),
        scout_hit("162.159.193.8:2408", 30, "HEL", "FI"),
    ];
    working.extend((0..18).map(|i| scout_reject(&format!("8.6.112.{i}:500"), "no_ping", -1, "")));
    working.push(scout_done(100));
    let log = install_scout_runs(&h, &[leaked, working]);
    let m = h.started().await;
    let mut creates = h.hits("POST", "/tunnels");
    let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    let runs = scout_runs(&log);
    assert_eq!(runs.len(), 2, "после убедительного прогона подбор кончен");
    let endpoints: Vec<&str> = gw["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["endpoint"].as_str().unwrap())
        .collect();
    assert_eq!(endpoints, ["162.159.193.8:2408", "162.159.193.7:2408"]);
    let create = recv_timeout(&mut creates, "POST /tunnels").await;
    assert_eq!(create.body["peer"]["endpoint"], "162.159.193.8:2408");
    let (_, st) = h.get("/api/m/freevpn/state").await;
    let saved = &st["config"]["awg"];
    assert_eq!(saved["signatureProfile"], "dns");
    assert_eq!(create.body["interface"]["awg"]["i1"], saved["i1"]);
    assert_eq!(runs[1]["awg"]["jmin"], saved["jmin"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B28, B47: ни одна маскировка не убедительна — туннель всё равно создаётся, с той, где доля
// ответивших больше; победил прогон с маскировкой настроек — они не меняются. Сбой помощника во
// время подбора найденного не отменяет.
#[tokio::test]
async fn get_warp_without_convincing_mask_takes_best_share() {
    let run = |endpoint: &str, scanned: u32| {
        vec![scout_hit(endpoint, 20, "FRA", "DE"), scout_done(scanned)]
    };
    let (first, second, third) = ("162.159.193.1:2408", "162.159.193.2:2408", "162.159.193.3:2408");
    let broken = vec![json!({"type": "error", "message": "сбой"})];
    for (name, runs, want, profile) in [
        ("second", [run(first, 300), run(second, 50), run(third, 100)], second, "dns"),
        ("first", [run(first, 50), run(second, 300), run(third, 300)], first, "quic_initial"),
        ("empty", [run(first, 300), vec![scout_done(50)], vec![scout_done(50)]], first, "quic_initial"),
        ("broken", [run(first, 300), broken.clone(), broken], first, "quic_initial"),
    ] {
        let h = gw_module(&format!("fv-gw-share-{name}"), json!([])).await;
        let log = install_scout_runs(&h, &runs);
        let m = h.started().await;
        let mut creates = h.hits("POST", "/tunnels");
        let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
        assert_eq!(gw["stage"], "done", "{name}: {gw}");
        assert_eq!(scout_runs(&log).len(), if name == "broken" { 2 } else { 3 }, "{name}");
        assert_eq!(gw["hits"].as_array().unwrap().len(), 1, "{name}: {gw}");
        assert_eq!(gw["hitsFound"], 1, "{name}: счёт — от победившего прогона, не от последнего");
        let create = recv_timeout(&mut creates, "POST /tunnels").await;
        assert_eq!(create.body["peer"]["endpoint"], want, "{name}");
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["config"]["awg"]["signatureProfile"], profile, "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B47: хранятся десять лучших находок, счёт — всех.
#[tokio::test]
async fn get_warp_keeps_ten_hits_and_counts_all() {
    let h = gw_module("fv-gw-keep", json!([])).await;
    let mut lines: Vec<Value> = (0..12)
        .map(|i| scout_hit(&format!("162.159.193.{}:2408", 20 - i), 40 - i, "FRA", "DE"))
        .collect();
    lines.push(scout_done(12));
    install_scout_lines(&h, &lines);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
    assert_eq!((&gw["stage"], &gw["hitsFound"]), (&json!("done"), &json!(12)), "{gw}");
    assert_eq!(gw["hits"].as_array().unwrap().len(), 10);
    assert_eq!(gw["hits"][0]["endpoint"], "162.159.193.9:2408");
    assert_eq!(m.stop().await, exit::OK);
}

// B47: маскировка работает, но нашлись только пропускаемые площадки — другая маскировка площадку не
// сменит: подбор не начинается, а пользователю предлагается запасной сервер.
#[tokio::test]
async fn get_warp_working_mask_with_only_excluded_colos_stops_search() {
    let h = gw_module("fv-gw-only-excl", json!([])).await;
    let lines = [
        scout_reject("162.159.192.11:2408", "colo_excluded", 20, "DME"),
        scout_reject("162.159.192.12:2408", "colo_excluded", 12, "LED"),
        scout_done(10),
    ];
    let log = install_scout_lines(&h, &lines);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!((&gw["stage"], &gw["failedStage"]), (&json!("failed"), &json!("search")), "{gw}");
    assert_eq!(gw["fallbackHit"]["endpoint"], "162.159.192.12:2408");
    assert_eq!(scout_runs(&log).len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

/// Модуль, у которого в настройках маскировка прежних сборок: без сигнатуры, четыре пакета.
async fn gw_module_with_old_masking(name: &str) -> H {
    let h = gw_module(name, json!([])).await;
    let mut disk = h.disk::<Value>();
    disk["config"]["awg"] =
        json!({"signatureProfile": "none", "jc": 4, "jmin": 40, "jmax": 70});
    std::fs::write(h.data(), disk.to_string()).unwrap();
    h
}

/// Прежняя маскировка пропускает один случайный ответ, подобранная работает, но отвечают с ней
/// только пропускаемые площадки.
fn only_excluded_after_masking() -> [Vec<Value>; 2] {
    [
        vec![scout_hit("162.159.192.1:2408", 9, "ARN", "SE"), scout_done(100)],
        vec![scout_reject("162.159.192.12:2408", "colo_excluded", 12, "DME"), scout_done(1)],
    ]
}

// B28, B47: настройка «без сигнатуры, jc 4» → подбор нашёл маскировку, но отвечают только
// пропускаемые площадки → отказ с запасным сервером. Подключение через него идёт с найденной
// маскировкой, байт в байт, и без нового подбора.
#[tokio::test]
async fn get_warp_fallback_connects_with_the_masking_it_was_found_with() {
    let h = gw_module_with_old_masking("fv-gw-fb-mask").await;
    let [leaked, excluded] = only_excluded_after_masking();
    let again = vec![scout_hit("162.159.192.12:2408", 12, "DME", "RU"), scout_done(1)];
    let log = install_scout_runs(&h, &[leaked, excluded, again]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!((&gw["stage"], &gw["failedStage"]), (&json!("failed"), &json!("masking")), "{gw}");
    assert_eq!(gw["fallbackHit"]["endpoint"], "162.159.192.12:2408");

    // Кнопка «Подключиться через этот сервер».
    let gw = run_get_warp(
        &h,
        json!({"endpoints": ["162.159.192.12:2408"], "excludeColos": [], "reuseAccount": true}),
    )
    .await;
    assert_eq!((&gw["stage"], &gw["maskTotal"]), (&json!("done"), &json!(0)), "{gw}");
    let runs = scout_runs(&log);
    assert_eq!(runs.len(), 3);
    assert_eq!((&runs[0]["awg"]["jc"], &runs[0]["awg"]["i"][0]), (&json!(4), &json!("")));
    assert_eq!(runs[1]["awg"]["jc"], 10);
    assert_eq!(runs[2]["awg"], runs[1]["awg"]);
    let awg = &created_body(&h)["interface"]["awg"];
    assert_eq!(awg["jc"], 10);
    assert_eq!(awg["i1"], format!("<b 0x{}>", runs[1]["awg"]["i"][0].as_str().unwrap()));
    assert_eq!(m.stop().await, exit::OK);
}

// B47: маскировку сохранить не вышло — запасной сервер не предлагается: подключение пошло бы с
// прежней, с которой он не отвечал.
#[tokio::test]
async fn get_warp_no_fallback_when_its_masking_is_not_saved() {
    let h = gw_module_with_old_masking("fv-gw-fb-nosave").await;
    install_scout_runs(&h, &only_excluded_after_masking());
    let m = h.started().await;
    let dir = h.d.join("data");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let gw = run_get_warp(&h, json!({})).await;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!((&gw["stage"], gw.get("fallbackHit")), (&json!("failed"), None), "{gw}");
    assert_eq!(m.stop().await, exit::OK);
}

/// Ручной скан до конца: `scanner` из `/state`.
async fn run_scan(h: &H, body: Value) -> Value {
    let mut events = h.hits("POST", "/events");
    let (s, v) = h.post("/api/m/freevpn/scan/start", &body).await;
    assert_eq!(s, 200, "{v}");
    wait_event_reason(&mut events, "scan_finished").await;
    let (s, v) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s, 200, "{v}");
    v["scanner"].clone()
}

// B26, B28: с какой маскировкой искал движок, та и в статусе: и когда сигнатуру к `overrideAwg`
// собрал модуль, и когда длинную укоротил ради маршрута через WARP.
#[tokio::test]
async fn scan_status_shows_the_masking_the_engine_got() {
    let mut outer = own_warp_tunnel("162.159.192.1:2408");
    outer["link"]["kernel"] = json!("opkgtun3");
    let h = gw_module("fv-scan-ovr", json!([outer])).await;
    let log = install_scout_lines(&h, &[scout_hit("162.159.192.10:2408", 19, "HEL", "FI"), scout_done(1)]);
    let m = h.started().await;
    let long = format!("<b 0x{}>", "ab".repeat(1300));
    for (i, (body, jc, len)) in [
        (json!({"overrideAwg": {"signatureProfile": "quic_initial"}}), 10, 1200),
        (json!({"overrideAwg": {"jc": 5}}), 5, 1200),
        (json!({"overrideAwg": {"signatureProfile": "custom", "i1": long}}), 10, 1300),
        (
            json!({"overrideAwg": {"signatureProfile": "custom", "i1": long}, "ifname": "opkgtun3"}),
            10,
            1200,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let scan = run_scan(&h, body).await;
        let sent = scout_runs(&log)[i]["awg"].clone();
        let sig = sent["i"][0].as_str().unwrap();
        assert_eq!((&sent["jc"], sig.len()), (&json!(jc), len * 2), "{i}: {scan}");
        assert_eq!(scan["awg"]["i1"], format!("<b 0x{sig}>"), "{i}");
        assert_eq!(scan["awg"]["jc"], jc, "{i}");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B24, B28: находок нет, потому что отвечают только пропускаемые площадки, — ручной скан называет
// причину, лучший из ответивших серверов и маскировку, с которой он ответил. Никто не ответил —
// причины нет, это обычный пустой итог.
#[tokio::test]
async fn scan_with_only_excluded_colos_tells_why() {
    for (name, body) in [
        ("plain", json!({})),
        ("adaptive", json!({"filters": {"adaptive": true, "excludeColos": ["DME"]}})),
    ] {
        let h = gw_module(&format!("fv-scan-excl-{name}"), json!([])).await;
        let excluded = vec![
            scout_reject("162.159.192.11:2408", "colo_excluded", 20, "DME"),
            scout_reject("162.159.192.12:2408", "colo_excluded", 12, "DME"),
            scout_done(2),
        ];
        let log = install_scout_runs(&h, &[excluded, vec![scout_done(2)]]);
        let m = h.started().await;
        let scan = run_scan(&h, body.clone()).await;
        assert_eq!(scan["stage"], "failed", "{name}: {scan}");
        assert_eq!(scan["errorCode"], "freevpn.no_working_attempt", "{name}");
        assert_eq!(scan["error"], "отвечают только серверы пропускаемых площадок", "{name}");
        assert_eq!(scan["fallbackHit"]["endpoint"], "162.159.192.12:2408", "{name}");
        let run = scout_runs(&log)[0].clone();
        assert_eq!(run["emit_rejects"], true, "{name}: без отброшенных причины не узнать");
        let sent = run["awg"]["i"][0].as_str().unwrap();
        assert_eq!(scan["awg"]["i1"], format!("<b 0x{sent}>"), "{name}");

        let scan = run_scan(&h, body).await;
        assert_eq!(scan["stage"], "done", "{name}: {scan}");
        assert!(scan.get("fallbackHit").is_none() && scan.get("errorCode").is_none(), "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B39: имя, которое даёт модуль, свободно среди туннелей ядра, своих и чужих; введённое
// пользователем не меняется, кроме стандартного вида.
#[tokio::test]
async fn freevpn_given_name_is_free_among_tunnels() {
    let named = |id: &str, name: &str| {
        let mut t = tunnel_json(id, name, "162.159.192.1:2408", Some("freevpn"));
        t["publicKey"] = json!(sample_acct(id, "tok", [90u8; 32]).public_key);
        t
    };
    let list = json!([
        named("t-namaaa", "WARP HEL"),
        tunnel_json("t-nambbb", "WARP HEL 2", "192.0.2.1:51820", None),
        named("t-namccc", "WARP HEL 4"),
        named("t-namddd", "WARP"),
    ]);
    for (case, colo, name, want) in [
        ("empty", "HEL", "", "WARP HEL 3"),
        ("std", "HEL", "WARP", "WARP HEL 3"),
        ("num", "HEL", "WARP 5", "WARP HEL 5"),
        ("num-taken", "HEL", "WARP 4", "WARP HEL 3"),
        ("own", "HEL", "Мой", "Мой"),
        ("typed", "HEL", "WARP HEL", "WARP HEL"),
        ("no-colo", "", "", "WARP 2"),
        ("no-colo-typed", "", "WARP", "WARP"),
    ] {
        let h = gw_module(&format!("fv-name-{case}"), list.clone()).await;
        let m = h.started().await;
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({"action": "create", "endpoint": "162.159.192.9:2408", "colo": colo,
                        "name": name, "reuseAccount": true}),
            )
            .await;
        assert_eq!(s, 200, "{case}: {v}");
        assert_eq!(created_body(&h)["name"], want, "{case}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B39, B41: смена сервера имени туннеля не трогает. Имя по площадке даёт только создание: его первый
// сервер не ответил, туннель ставится на следующий — первое свободное имя новой площадки.
// Мутация: `created: true` при смене → красный.
#[tokio::test]
async fn freevpn_only_creation_names_the_tunnel_by_place() {
    for (case, others, want) in [
        ("free", &["Дом"][..], "WARP ARN"),
        ("taken", &["WARP ARN", "WARP ARN 2"][..], "WARP ARN 3"),
        ("number-dropped", &["WARP FRA"][..], "WARP ARN"),
    ] {
        let list = ["t-othaaa", "t-othbbb"]
            .iter()
            .zip(others)
            .map(|(id, name)| tunnel_json(id, name, "192.0.2.1:51820", None))
            .collect();
        let mut h =
            gw_module_with(&format!("fv-name-{case}"), Value::Array(list), |ep| ep == THREE[1]).await;
        h.waits.connect = WAIT_SHORT;
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({})).await;
        assert_eq!(gw["result"]["name"], want, "{case}: {gw}");
        assert_eq!(m.stop().await, exit::OK);
    }

    let h = gw_module("fv-name-swap", json!([own_warp_tunnel("162.159.192.1:2408")])).await;
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!((&gw["stage"], &gw["result"]["name"]), (&json!("done"), &json!("WARP HEL")), "{gw}");
    let (s, v) = h.post("/api/m/freevpn/apply", &swap_to("162.159.192.9:2408", "ARN")).await;
    assert_eq!((s, &v["name"]), (200, &json!("WARP HEL")), "{v}");
    assert!(put_bodies(&h).iter().all(|b| b.get("name").is_none()));
    assert_eq!(m.stop().await, exit::OK);
}

// B47: чужой туннель и свой не-WARP — отказ до поиска.
#[tokio::test]
async fn get_warp_swap_refuses_foreign_tunnel() {
    let foreign = tunnel_json(SWAP_ID, "Чужой", "162.159.192.1:2408", None);
    let mut plain = tunnel_json(SWAP_ID, "Свой, не WARP", "203.0.113.5:51820", Some("freevpn"));
    plain["peer"]["publicKey"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=");
    for (name, tun) in [("foreign", foreign), ("plain", plain)] {
        let h = gw_module(&format!("fv-gw-swap-{name}"), json!([tun])).await;
        let log = install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
        assert_eq!((&gw["stage"], &gw["failedStage"]), (&json!("failed"), &json!("account")));
        assert_eq!(gw["errorCode"], "freevpn.not_owned", "{name}");
        assert!(!log.exists(), "{name}: помощник запущен");
        assert_eq!(count(&h, "PUT", "/tunnels"), 0);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B46: поля создания в запросе смены — ошибка, а не молча забытый ввод.
#[tokio::test]
async fn get_warp_swap_rejects_create_fields() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let h = gw_module("fv-gw-swap-400", json!([tun])).await;
    install_scout_lines(&h, &[]);
    let m = h.started().await;
    for extra in [
        json!({"name": "WARP"}),
        json!({"addressV4": "172.16.0.9"}),
        json!({"reuseAccount": false}),
        json!({"relayUrl": "https://relay.example.org"}),
        json!({"targetId": " "}),
        json!({"excludeColos": ["kja"]}),
        json!({"excludeColos": ["LED", "moscow"]}),
    ] {
        let mut body = json!({"targetId": SWAP_ID});
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (s, v) = h.post("/api/m/freevpn/get-warp/start", &body).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (400, Some("freevpn.invalid_input")),
            "{extra}: {v}"
        );
    }
    assert_eq!(get_warp_state(&h).await["stage"], "idle");
    assert_eq!(m.stop().await, exit::OK);
}

// B47: запасной сервер — только отброшенный по площадке и ответивший на ping, самый быстрый.
#[tokio::test]
async fn get_warp_fallback_is_only_a_colo_excluded_reject() {
    let h = gw_module("fv-gw-fb", json!([])).await;
    let log = install_scout_lines(
        &h,
        &[
            scout_reject("162.159.192.10:2408", "rtt", 5, "DME"),
            scout_reject("162.159.192.11:2408", "colo_excluded", 20, "DME"),
            scout_reject("162.159.192.12:2408", "colo_excluded", 12, "DME"),
            scout_reject("162.159.192.13:2408", "colo_excluded", 15, "LED"),
            scout_reject("162.159.192.14:2408", "colo_excluded", 0, "LED"),
            scout_reject("162.159.192.15:2408", "no_ping", 0, ""),
            scout_reject("162.159.192.16:2408", "colo_excluded", -1, "LED"),
        ],
    );
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(gw["stage"], "failed", "{gw}");
    assert_eq!(gw["errorCode"], "freevpn.no_working_attempt");
    let fb = &gw["fallbackHit"];
    assert_eq!(fb["endpoint"], "162.159.192.12:2408", "{gw}");
    assert_eq!((&fb["pingMs"], &fb["colo"]), (&json!(12), &json!("DME")));
    // Без этого настоящий помощник об отброшенных не сообщает.
    for run in scout_runs(&log) {
        assert_eq!(run["emit_rejects"], true);
    }

    // Следующий запуск начинается без прежнего запасного сервера.
    start_stuck_search(&h, json!({})).await;
    assert!(get_warp_state(&h).await.get("fallbackHit").is_none());
    assert_eq!(m.stop().await, exit::OK);
}

// B47: запасной сервер отличается только пропускаемой площадкой: остальные условия запроса он
// проходит; Telegram у отброшенных движок не проверяет — с `requireTelegram` его нет.
#[tokio::test]
async fn get_warp_fallback_meets_other_filters() {
    let mut german = scout_reject("162.159.192.14:2408", "colo_excluded", 30, "LED");
    german["loc"] = json!("DE");
    let lines = [
        scout_reject("162.159.192.12:2408", "colo_excluded", 12, "DME"),
        german,
        json!({"type": "done", "scanned": 2}),
    ];
    for (name, body, want) in [
        ("country", json!({"allowedCountries": ["de"]}), json!("162.159.192.14:2408")),
        ("nobody", json!({"allowedCountries": ["FI"]}), Value::Null),
        ("telegram", json!({"requireTelegram": true}), Value::Null),
    ] {
        let h = gw_module(&format!("fv-gw-fb-{name}"), json!([])).await;
        install_scout_lines(&h, &lines);
        let m = h.started().await;
        let gw = run_get_warp(&h, body).await;
        assert_eq!(gw["stage"], "failed", "{name}: {gw}");
        assert_eq!(gw["fallbackHit"]["endpoint"], want, "{name}: {gw}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B47: есть находка — запасного сервера в статусе нет, даже если создать туннель не вышло.
#[tokio::test]
async fn get_warp_no_fallback_when_hits_exist() {
    let h = gw_module("fv-gw-fb-hit", json!([])).await;
    install_scout_lines(
        &h,
        &[
            scout_reject("162.159.192.12:2408", "colo_excluded", 12, "DME"),
            scout_hit("162.159.193.7:2408", 20, "FRA", "DE"),
            scout_reject("162.159.192.13:2408", "colo_excluded", 11, "DME"),
        ],
    );
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert!(gw.get("fallbackHit").is_none(), "{gw}");

    h.fake.rule(
        "POST",
        "/tunnels",
        400,
        json!({"code": "invalid_body", "message": "отказ ядра"}),
    );
    let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
    assert_eq!((&gw["stage"], &gw["failedStage"]), (&json!("failed"), &json!("create")));
    assert!(gw.get("fallbackHit").is_none(), "{gw}");
    assert_eq!(m.stop().await, exit::OK);
}

// Запасной сервер берётся теми же ручками: его адрес и пустой список исключений.
#[tokio::test]
async fn get_warp_fallback_endpoint_can_be_requested() {
    let h = gw_module("fv-gw-fb-go", json!([])).await;
    let log = install_scout_lines(&h, &[scout_hit("162.159.192.12:2408", 12, "DME", "RU")]);
    let m = h.started().await;
    let mut creates = h.hits("POST", "/tunnels");
    let gw = run_get_warp(
        &h,
        json!({"endpoints": ["162.159.192.12:2408"], "excludeColos": []}),
    )
    .await;
    assert_eq!(gw["stage"], "done", "{gw}");
    let sent = &scout_runs(&log)[0];
    assert_eq!(sent["endpoints"], json!(["162.159.192.12:2408"]));
    assert_eq!(sent["exclude_colos"], json!([]));
    let create = recv_timeout(&mut creates, "POST /tunnels").await;
    assert_eq!(create.body["peer"]["endpoint"], "162.159.192.12:2408");
    assert_eq!(m.stop().await, exit::OK);
}

// B46: общий путь смены не открыл ручную смену во время операции.
#[tokio::test]
async fn freevpn_apply_swap_still_refused_during_get_warp() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let h = gw_module("fv-gw-swap-busy", json!([tun])).await;
    let m = h.started().await;
    start_stuck_search(&h, json!({"targetId": SWAP_ID})).await;
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({"action": "swap", "targetId": SWAP_ID, "endpoint": "162.159.192.3:2408"}),
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{v}");
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

/// Тело `POST /tunnels` последнего созданного туннеля.
pub(super) fn created_body(h: &H) -> Value {
    h.fake
        .requests()
        .iter()
        .rev()
        .find(|r| r.method == "POST" && r.path == "/tunnels")
        .expect("туннель не создавался")
        .body
        .clone()
}

// B14, B16: 172.16.0.2 Cloudflare выдаёт всем; его держит интерфейс, который завели до модуля и
// которого среди туннелей ядра нет. Новый туннель берёт следующий свободный, заданный явно занятый
// адрес отклоняется.
#[tokio::test]
async fn freevpn_address_of_foreign_interface_is_taken() {
    let h = gw_module("fv-addr-foreign", json!([])).await;
    *h.iface_ipv4.lock().unwrap() =
        ["127.0.0.1", "192.168.1.1", "172.16.0.2"].map(str::to_owned).to_vec();
    install_scout_runs(&h, &[vec![scout_hit("162.159.192.10:2408", 19, "HEL", "FI"), scout_done(1)]]);
    let m = h.started().await;

    let apply = |address: &str| {
        json!({"action": "create", "endpoint": "162.159.192.1:2408", "reuseAccount": true,
               "addressV4": address})
    };
    let (s, v) = h.post("/api/m/freevpn/apply", &apply("172.16.0.2")).await;
    assert_eq!((s, &v["code"]), (409, &json!("freevpn.address_in_use")), "{v}");
    let (s, v) = h
        .post("/api/m/freevpn/account/address", &json!({"address": "172.16.0.2"}))
        .await;
    assert_eq!((s, &v["code"]), (409, &json!("freevpn.address_in_use")), "{v}");
    assert_eq!(count(&h, "POST", "/tunnels"), 0);

    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(created_body(&h)["interface"]["addresses"], json!(["172.16.0.3/32"]));
    assert_eq!(m.stop().await, exit::OK);
}

#[test]
fn iface_ipv4_reads_this_machine() {
    assert!(iface_ipv4().unwrap().contains(&"127.0.0.1".to_owned()));
}

// B43: `generated` у источника маскировки — её собрал модуль, и с тех пор она не менялась; панель
// спрашивает перед заменой только о той, которую иначе не вернуть. Туннель правили в карточке,
// маскировку дал пользователь — признака нет.
#[tokio::test]
async fn freevpn_generated_masking_is_told_from_own() {
    let h = gw_module("fv-mask-own", json!([])).await;
    install_scout_runs(&h, &[vec![scout_hit("162.159.192.10:2408", 19, "HEL", "FI"), scout_done(1)]]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(gw["stage"], "done", "{gw}");

    let generated = async || {
        let (s, v) = h.get("/api/m/freevpn/targets").await;
        assert_eq!(s, 200, "{v}");
        v["obfuscationSources"][0]["generated"].clone()
    };
    let mut created = tunnel_json("t-gwnew2", "WARP HEL", "162.159.192.10:2408", Some("freevpn"));
    created["interface"]["awg"] = created_body(&h)["interface"]["awg"].clone();
    h.fake.rule("GET", "/tunnels", 200, json!([created]));
    assert_eq!(generated().await, true, "после «Получить»");
    assert_eq!(m.stop().await, exit::OK);
    let m = h.started().await;
    assert_eq!(generated().await, true, "после перезапуска");

    // Правка любого поля, которое смена сервера сотрёт, — уже своя маскировка.
    for (field, value) in [
        ("i1", json!("<b 0x01>")),
        ("jc", json!(11)),
        ("s1", json!(15)),
        ("s4", json!(7)),
        ("h1", json!("5-10")),
        ("h4", json!("77")),
        ("headerProtectionKey", json!("a2V5")),
        ("contentPaddingAddition", json!("1-9")),
        ("rekeyAfterTime", json!("100-110")),
        ("randomTrailers", json!(true)),
        ("disableCookies", json!(true)),
    ] {
        let mut edited = created.clone();
        edited["interface"]["awg"][field] = value;
        h.fake.rule("GET", "/tunnels", 200, json!([edited]));
        assert_eq!(generated().await, false, "{field} сменили в карточке туннеля");
    }
    // Длину очереди смена сервера сохраняет.
    let mut edited = created.clone();
    edited["interface"]["awg"]["qlen"] = json!(1234);
    h.fake.rule("GET", "/tunnels", 200, json!([edited]));
    assert_eq!(generated().await, true, "qlen — не маскировка");

    live_core(&h, "t-gwnew2", json!([created]), |_| true);
    let gw = run_get_warp(&h, json!({"targetId": "t-gwnew2"})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    let (_, v) = h.get("/api/m/freevpn/targets").await;
    assert_ne!(
        v["obfuscationSources"][0]["awg"]["i1"], created["interface"]["awg"]["i1"],
        "смена сервера обязана принести новую сигнатуру"
    );
    assert_eq!(generated().await, true, "после «Сменить сервер»");

    let swap = async |extra: Value| {
        let mut b = json!({"action": "swap", "targetId": "t-gwnew2", "endpoint": "162.159.192.11:2408"});
        b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (s, v) = h.post("/api/m/freevpn/apply", &b).await;
        assert_eq!(s, 200, "{v}");
        generated().await
    };
    assert_eq!(swap(json!({})).await, true, "маскировку не трогали");
    let own = json!({"signatureProfile": "custom", "jc": 4, "jmin": 40, "jmax": 70, "i1": "<b 0x01>"});
    assert_eq!(swap(json!({"awg": own})).await, false, "маскировка пользователя");
    assert_eq!(swap(json!({"protocol": "wg"})).await, true, "без маскировки");
    assert_eq!(h.disk::<Value>()["masks"].as_object().unwrap().len(), 1);

    let mut events = h.hits("POST", "/events");
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.emit(CoreEvent::TunnelDeleted { id: "t-gwnew2".parse().unwrap() });
    wait_event_reason(&mut events, "tunnel_deleted").await;
    assert!(h.disk::<Value>().get("masks").is_none());
    assert_eq!(m.stop().await, exit::OK);
}
