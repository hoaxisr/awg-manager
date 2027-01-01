//! Автозамена из-за задержки (B87): туннель работает, но отвечает медленно.

use super::autoswap_proton::proton_module;
use super::autoswap_verdict::cancelled_from;
use super::*;

/// Модуль, у чьего туннеля нынешний сервер отвечает за `now` мс.
async fn slow_module(name: &str, now: Option<u32>, answers: impl Fn(&str) -> bool + Send + Sync + 'static) -> H {
    let mut h = auto_module(name, answers).await;
    edit_disk(&h, |d| d["owned"] = json!([SWAP_ID]));
    h.pinger = tunnel_ping(now);
    h
}

/// Модуль запущен, туннель отвечает медленно; ещё — файл данных до этого.
async fn started_slow(h: &H) -> (Running, Value, mpsc::UnboundedReceiver<Recorded>) {
    let m = h.started().await;
    let (disk, events) = (h.disk(), h.hits("POST", "/events"));
    goes_slow(h, SWAP_ID);
    (m, disk, events)
}

// B69, B87, B88: сервер на 20 % быстрее ставится одной записью, в истории — задержка, которую увидела проверка, и
// без причины обрыва; итог говорит проверка. Поиск — чужим ключом. Вторая серия в тот же час поиска не начинает.
// Мутации: порог 79 %; `slowMs` не писать; без срока → красный.
#[tokio::test]
async fn slow_tunnel_gets_a_faster_server() {
    let h = slow_module("fv-slow-swap", Some(200), |_| true).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[1], 161, "ARN", "SE"), scout_hit(THREE[0], 160, "FRA", "DE")]);
    let (m, _, mut events) = started_slow(&h).await;
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0]]));
    let item = swap_items(&h).remove(0);
    assert_eq!((&item["slowMs"], &item["pingMs"], item.get("cause")), (&json!(240), &json!(160), None), "{item}");
    let runs = scout_runs(&log);
    let key = sample_acct("gw-scan", "tok-gw-scan", [82u8; 32]).private_key.clone();
    assert_eq!((runs.len(), &runs[0]["private_key"], &runs[0]["max_candidates"]), (1, &json!(key.as_str()), &json!(400)));
    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    changed(&h, SWAP_ID);
    verdict_is(&h, &mut events, "works").await;
    let mut reads = h.hits("GET", "/tunnels");
    goes_slow(&h, SWAP_ID);
    settled(&h, &mut reads, 1).await;
    assert_eq!((searches(&mut events), &auto_row(&h, SWAP_ID).await["phase"]), (0, &json!("idle")));
    assert_eq!(m.stop().await, exit::OK);
}

// B87, B88: быстрее не нашлось, задержка находки неизвестна либо нынешняя не измерилась — туннель и файл данных
// прежние, а попытка видна. Нечего сравнивать — поиска нет. Мутации: ставить лучшую находку; брать `ping_ms: 0`;
// без замера искать → красный.
#[tokio::test]
async fn slow_tunnel_keeps_its_server() {
    for (name, now, found, result, code, ran) in [
        ("worse", Some(200), 161, "notFaster", "freevpn.no_faster_server", true),
        ("unknown", Some(200), 0, "notFaster", "freevpn.no_faster_server", true),
        ("silent", None, 20, "notFaster", "freevpn.ping_failed", false),
        ("empty", Some(200), -1, "empty", "freevpn.no_working_attempt", true),
    ] {
        let h = slow_module(&format!("fv-slow-keep-{name}"), now, |_| true).await;
        let line = match u32::try_from(found) {
            Ok(ping) => scout_hit(THREE[0], ping, "FRA", "DE"),
            Err(_) => scout_done(400),
        };
        let log = install_scout_lines(&h, &[line]);
        let (m, disk, mut events) = started_slow(&h).await;
        let row = auto_end(&h, &mut events).await;
        let last = &row["lastAttempt"];
        assert_eq!((&last["result"], &last["errorCode"], &last["slowMs"]), (&json!(result), &json!(code), &json!(240)), "{row}");
        assert_eq!((last.get("cause"), row.get("nextIn"), log.exists()), (None, None, ran), "{name}: {row}");
        assert_eq!((written_endpoints(&h), h.disk::<Value>()), (vec![], disk), "{name}");
        assert_eq!(h.target_of(SWAP_ID).await["status"]["code"], "working", "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67, B87: ни одна быстрая находка не соединилась — туннель на прежнем сервере, смены не было, и обрыв потом
// начинается с нуля. Мутация: не возвращать / считать поиск пустым поиском обрыва → красный.
#[tokio::test]
async fn slow_server_returns_if_none_answers() {
    let h = slow_module("fv-slow-back", Some(200), |ep| ep == OLD).await;
    let log = install_scout_lines(&h, &three_hits());
    let (m, mut disk, mut events) = started_slow(&h).await;
    let row = auto_end(&h, &mut events).await;
    assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], THREE[1], THREE[2], OLD]));
    disk["swaps"] = json!({SWAP_ID: {"items": [], "total": 0}});
    assert_eq!(h.disk::<Value>(), disk);
    assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.not_connected", "{row}");
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    let next = scout_runs(&log)[1].clone();
    assert_eq!((&next["max_candidates"], &next["exclude_endpoints"]), (&json!(400), &json!([OLD])));
    assert_eq!(m.stop().await, exit::OK);
}

// B87: свободного ключа нет. Ключом туннеля поиск рвал бы рабочую связь, новый не регистрируется. Мутация: искать
// ключом туннеля один раз, как при переехавшем сервере → красный.
#[tokio::test]
async fn slow_search_needs_a_spare_key() {
    let mut h = slow_module("fv-slow-key", Some(200), |_| true).await;
    let fetch = FetchServer::install(&mut h, |_| (200, reg_ok_json("new-reg", "tok-new")));
    edit_disk(&h, |d| {
        d.as_object_mut().unwrap().remove("scanAccount");
    });
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let (m, _, mut events) = started_slow(&h).await;
    let row = auto_end(&h, &mut events).await;
    assert_eq!((&row["lastAttempt"]["errorCode"], &row["lastAttempt"]["slowMs"]), (&json!("freevpn.key_in_use"), &json!(240)), "{row}");
    assert_eq!((log.exists(), fetch.calls(), written_endpoints(&h)), (false, vec![], vec![]));
    assert_eq!(m.stop().await, exit::OK);
}

// B87: автоподмена выключена либо туннель — ProtonVPN: медленный ответ поиска не начинает. Мутация: не смотреть
// на выключатель / на ProtonVPN → красный.
#[tokio::test]
async fn slow_search_is_only_for_warp_with_autoswap() {
    let off = slow_module("fv-slow-off", Some(200), |_| true).await;
    edit_disk(&off, |d| d["autoswapOff"] = json!([SWAP_ID]));
    not_sought(off).await;
    not_sought(proton_module("fv-slow-proton", |_| true).await).await;
}

/// Туннель отвечает медленно, а сервер ему не ищется.
async fn not_sought(h: H) {
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let (mut events, mut reads) = (h.hits("POST", "/events"), h.hits("GET", "/tunnels"));
    goes_slow(&h, SWAP_ID);
    settled(&h, &mut reads, 1).await;
    assert_eq!((searches(&mut events), written_endpoints(&h)), (0, vec![]));
    assert_eq!(m.stop().await, exit::OK);
}

// B87: быстрый ответ кончает поиск, а провалы — отменяют: туннель лежит, ему ищут сервер уже как лежащему.
// Мутация: смотреть только на состояние проверки → красный.
#[tokio::test]
async fn fast_answer_or_outage_cancels_the_slow_search() {
    cancelled_from(
        "fv-slow-fast",
        |h| goes_slow(h, SWAP_ID),
        |h| {
            core_set(h, SWAP_ID, |t| set_check(t, "ok", None));
            changed(h, SWAP_ID);
        },
    )
    .await;

    let h = slow_module("fv-slow-down", Some(200), |_| true).await;
    let (log, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 900, "FRA", "DE"));
    let (m, _, mut events) = started_slow(&h).await;
    wait_event_reason(&mut events, "get_warp_started").await;
    // Первый поиск дошёл до помощника и ждёт; удача медленного туннеля его не снимает.
    while !log.exists() {
        recv_timeout(&mut events, "поиск по задержке").await;
        changed(&h, SWAP_ID);
    }
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_started").await;
    drop(open_gate(&gate).await);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    let item = swap_items(&h).remove(0);
    assert_eq!((&item["cause"], item.get("slowMs"), &item["pingMs"]), (&json!("no_link"), None, &json!(900)), "{item}");
    assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0]]));
    assert_eq!(m.stop().await, exit::OK);
}

// B69, B87: пока поиск ждал очереди, у медленного туннеля не прошла одна проба. Сервер меняют из-за задержки — так и
// в истории. Мутация: причина из последней пробы → красный.
#[tokio::test]
async fn a_single_failure_is_not_the_reason() {
    const SLOW: &str = "t-swpbbb";
    let mut slow = own_warp_tunnel(OLD);
    slow["id"] = json!(SLOW);
    let mut h = gw_module("fv-slow-reason", json!([own_warp_tunnel(OLD), slow])).await;
    h.waits.connect = WAIT_SHORT;
    let (_, gate) = install_gated_scout(&h, &scout_done(400));
    let (m, mut events) = started_down(&h).await;
    wait_event_reason(&mut events, "get_warp_stage").await;
    goes_slow(&h, SLOW);
    phase_is(&h, &mut events, SLOW, "queued").await;
    core_set(&h, SLOW, |t| {
        set_check(t, "failing", Some("no_link"));
        t["check"]["slow"] = json!(true);
    });
    let waiting = open_gate(&gate).await;
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    drop(waiting);
    phase_is(&h, &mut events, SLOW, "idle").await;
    let row = auto_row(&h, SLOW).await;
    let swap = &row["swaps"][0];
    assert_eq!((&swap["slowMs"], swap.get("cause")), (&json!(240), None), "{row}");
    assert_eq!(m.stop().await, exit::OK);
}
