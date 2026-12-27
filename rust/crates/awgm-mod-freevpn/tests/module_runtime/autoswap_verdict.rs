//! Автозамена: замена, отмена, приговор серверу.

use super::*;

// B66, B67, B69: туннель лёг — модуль сам ищет сервер и ставит его одной записью; итога в истории
// ещё нет. `recovered` поиска не начинает. Мутация: начинать и по `recovered` / `Works` сразу после
// `PUT` → красный.
#[tokio::test]
async fn failed_event_swaps_server() {
    let h = auto_module("fv-auto-swap", |_| true).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    let mut reads = h.hits("GET", "/tunnels");
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    check_event(&h, SWAP_ID, CheckEvent::Recovered);
    settled(&h, &mut reads, 1).await;
    assert_eq!(searches(&mut events), 0, "лежит, но серии провалов не было");

    check_event(&h, SWAP_ID, CheckEvent::Failed);
    assert_swapped(&auto_end(&h, &mut events).await);
    let runs = scout_runs(&log);
    assert_eq!(runs.len(), 1);
    assert_eq!((&runs[0]["max_candidates"], &runs[0]["exclude_endpoints"]), (&json!(400), &json!([OLD])));
    let puts = put_bodies(&h);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0]["peer"]["endpoint"], THREE[0]);
    assert_eq!(puts[0]["name"], Value::Null, "имя не меняется");
    let items = swap_items(&h);
    let at = items[0]["at"].clone();
    assert_eq!(
        items,
        [json!({"at": at, "auto": true, "cause": "no_link", "oldEndpoint": OLD, "newEndpoint": THREE[0],
                "colo": "FRA", "pingMs": 20})]
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B67: провал — только пока туннель лежит: старое `failed` приходит и после ответа на `PUT`, а при
// лежащем WAN проверка на паузе. Итога такое событие тоже не ставит. Мутация: верить событию → красный.
#[tokio::test]
async fn wan_pause_does_not_swap() {
    let h = auto_module("fv-auto-paused", |_| true).await;
    edit_disk(&h, |d| {
        let placed = json!({"at": 1, "auto": true, "oldEndpoint": THREE[0], "newEndpoint": OLD});
        d["swaps"] = json!({SWAP_ID: {"total": 1, "items": [placed]}});
    });
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    core_set(&h, SWAP_ID, |t| set_check(t, "paused", None));
    let m = h.started().await;
    let (mut reads, mut events) = (h.hits("GET", "/tunnels"), h.hits("POST", "/events"));
    for state in ["paused", "waiting", "failing", "ok", "off"] {
        core_set(&h, SWAP_ID, |t| set_check(t, state, None));
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        settled(&h, &mut reads, 1).await;
    }
    assert_eq!(searches(&mut events), 0);
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(swap_items(&h)[0]["verdict"], "works", "провала не было");
    assert_eq!(m.stop().await, exit::OK);
}

// B69: сервер заработал — говорит проверка туннеля. Мутация: не писать итог → красный.
#[tokio::test]
async fn verdict_works_on_recovered() {
    for by_event in [true, false] {
        let h = auto_module(&format!("fv-auto-works-{by_event}"), |_| true).await;
        install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        auto_end(&h, &mut events).await;
        assert_eq!(swap_items(&h)[0].get("verdict"), None);
        if by_event {
            // Событие главнее: к чтению туннель успел снова провалить пробу.
            core_set(&h, SWAP_ID, |t| set_check(t, "failing", Some("no_link")));
            check_event(&h, SWAP_ID, CheckEvent::Recovered);
        } else {
            core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
            changed(&h, SWAP_ID);
        }
        verdict_is(&h, &mut events, "works").await;
        assert_eq!(put_bodies(&h).len(), 1);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B66, B69: поставленный сервер не заработал — итог в истории, и сразу следующий поиск, мимо обоих
// прежних серверов. Мутация: не помнить поставленные / ждать `recovered` → красный.
#[tokio::test]
async fn verdict_not_working_on_failed() {
    let h = auto_module("fv-auto-bad", |_| true).await;
    let log = install_scout_runs(
        &h,
        &[vec![scout_hit(THREE[0], 20, "FRA", "DE")], vec![scout_hit(THREE[1], 21, "ARN", "SE")]],
    );
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    for _ in 0..2 {
        goes_down(&h, SWAP_ID);
        auto_end(&h, &mut events).await;
    }
    let items = swap_items(&h);
    assert_eq!((&items[0]["newEndpoint"], &items[0]["verdict"]), (&json!(THREE[0]), &json!("not_working")));
    assert_eq!((&items[1]["newEndpoint"], items[1].get("verdict")), (&json!(THREE[1]), None));
    assert_eq!(scout_runs(&log)[1]["exclude_endpoints"], json!([THREE[0]]));
    // Третий поиск не берёт и первого, хотя у туннеля стоит уже второй.
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    assert_eq!(scout_runs(&log)[2]["exclude_endpoints"], json!(THREE[..2]));
    assert_eq!(m.stop().await, exit::OK);
}

// B66, B67: ничего не нашлось — туннель и файл данных прежние; дальше полный поиск, потом редкие.
// Мутация: `PUT` без находки / запись файла / другой размер → красный.
#[tokio::test]
async fn empty_search_keeps_server() {
    let h = auto_module("fv-auto-empty", |_| true).await;
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let m = h.started().await;
    let before = std::fs::metadata(h.data()).unwrap().modified().unwrap();
    let mut events = h.hits("POST", "/events");
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    let mut first_runs = Vec::new();
    for n in 1..=8 {
        let ran = scout_runs_or_none(&log);
        let mut reads = h.hits("GET", "/tunnels");
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        if [1, 2, 8].contains(&n) {
            let row = auto_end(&h, &mut events).await;
            assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.no_working_attempt", "{row}");
        } else {
            settled(&h, &mut reads, 1).await;
        }
        let runs = scout_runs(&log);
        if runs.len() > ran {
            first_runs.push((n, runs[ran]["max_candidates"].as_u64().unwrap(), runs.len() - ran > 1));
        }
    }
    assert_eq!(first_runs, [(1, 400, true), (2, 1500, true), (8, 150, false)]);
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(std::fs::metadata(h.data()).unwrap().modified().unwrap(), before);
    assert_eq!(m.stop().await, exit::OK);
}

pub(super) fn scout_runs_or_none(log: &Path) -> usize {
    if log.exists() { scout_runs(log).len() } else { 0 }
}

// B67: серии провалов во время поиска не считаются. Поиск пуст: поставленный сервер снял бы
// очередь сам. Мутация: ставить активного в очередь → красный.
#[tokio::test]
async fn failed_during_search_is_dropped() {
    let h = auto_module("fv-auto-drop", |_| true).await;
    let (_, gate) = install_gated_scout(&h, &scout_reject(THREE[0], "tg", 20, "DME"));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    let mut reads = h.hits("GET", "/tunnels");
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    settled(&h, &mut reads, 1).await;
    let open = open_gate(&gate).await;
    // Следующие запуски помощника (подбор маскировки) не ждут.
    std::fs::remove_file(&gate).unwrap();
    std::fs::write(&gate, "\n").unwrap();
    drop(open);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    // Чтение, которым исполнитель кончает операцию, могло уже пройти: ждём чтений от своих событий.
    let mut reads = h.hits("GET", "/tunnels");
    check_event(&h, "t-barrie", CheckEvent::Failed);
    settled(&h, &mut reads, 1).await;
    let started = h.fake.requests().iter().filter(|r| r.body["reason"] == "get_warp_started" && r.body["resource"] != "freevpn.card").count();
    assert_eq!((started, put_bodies(&h).len()), (1, 0));
    assert_eq!(m.stop().await, exit::OK);
}

/// Поиск завис; `act` делает его ненужным — операция отменяется, процесс поиска снят, туннель не
/// тронут.
async fn cancelled_by(name: &str, act: impl FnOnce(&H)) {
    let h = auto_module(name, |_| true).await;
    let pid = h.d.join("scout-pid");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\necho $$ > '{0}.tmp'\nmv '{0}.tmp' '{0}'\nexec sleep 30\n",
        pid.display()
    ));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    act(&h);
    wait_event_reason(&mut events, "get_warp_finished").await;
    if let Ok(pid) = std::fs::read_to_string(&pid) {
        assert!(!Path::new("/proc").join(pid.trim()).exists(), "{name}: процесс поиска жив");
    }
    assert_eq!(written_endpoints(&h), pairs("PUT", &[]), "{name}");
    assert_eq!(m.stop().await, exit::OK);
}

// B67. Мутация: не слушать `tunnel.changed` → красный.
#[tokio::test]
async fn disable_cancels_swap() {
    cancelled_by("fv-auto-disable", |h| {
        core_set(h, SWAP_ID, |t| {
            t["enabled"] = json!(false);
            set_check(t, "down", Some("no_link"));
        });
        changed(h, SWAP_ID);
    })
    .await;
}

// B67: туннель ожил сам, пока шёл поиск. Мутация: следить только за включённостью → красный.
#[tokio::test]
async fn recovery_cancels_swap() {
    cancelled_by("fv-auto-alive", |h| {
        core_set(h, SWAP_ID, |t| set_check(t, "ok", None));
        check_event(h, SWAP_ID, CheckEvent::Recovered);
    })
    .await;
}

// B67. Мутация: не слушать `tunnel.deleted` → красный.
#[tokio::test]
async fn delete_mid_swap() {
    cancelled_by("fv-auto-deleted", |h| {
        h.tunnels.lock().unwrap().as_array_mut().unwrap().clear();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.emit(CoreEvent::TunnelDeleted { id: SWAP_ID.parse().unwrap() });
    })
    .await;
}

/// Человек вписал туннелю другой сервер в карточке: `PUT` модуля для этого не нужен.
pub(super) fn user_server(h: &H, state: &str) {
    core_set(h, SWAP_ID, |t| {
        t["peer"]["endpoint"] = json!(USER);
        t["endpoint"] = json!(USER);
        // `down` — это три провала подряд: последняя проба неудачная.
        set_check(t, state, (state == "down").then_some("no_link"));
    });
}

const USER: &str = "162.159.192.77:2408";

// B67: сервер во время поиска сменил человек — это новое решение, что бы проверка о нём ни говорила.
// Мутация: другой адрес считать своим → красный.
#[tokio::test]
async fn user_server_cancels_search() {
    for state in ["waiting", "ok", "down"] {
        cancelled_by(&format!("fv-auto-user-{state}"), |h| {
            user_server(h, state);
            changed(h, SWAP_ID);
        })
        .await;
    }
}

// B67: события о чужой смене ещё нет, а запись уже собирается: адрес сверяется с тем, с которым операция
// началась. Мутация: не сверять → красный.
#[tokio::test]
async fn user_server_is_not_overwritten() {
    let h = auto_module("fv-auto-user-put", |_| true).await;
    let (log, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    user_server(&h, "down");
    drop(open_gate(&gate).await);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    // Обрыв и итог забывает следующее чтение, уже после конца операции.
    let kept = |row: &Value| row.get("nextIn").or(row.get("lastAttempt")).is_some();
    while kept(&auto_row(&h, SWAP_ID).await) {
        recv_timeout(&mut events, "обрыв забыт").await;
    }
    // Лёг и новый сервер — это другой обрыв: счёт с начала.
    std::fs::remove_file(&log).unwrap();
    let log = install_scout_lines(&h, &[scout_done(400)]);
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    auto_end(&h, &mut events).await;
    let first = &scout_runs(&log)[0];
    assert_eq!((&first["max_candidates"], &first["exclude_endpoints"]), (&json!(400), &json!([USER])));
    assert_eq!(m.stop().await, exit::OK);
}

// B67, B69: сервер автоподмены человек сменил раньше, чем проверка о нём сказала. Запись закрыта без итога
// и ждать нечего: на `tunnel.changed` исполнитель туннели больше не читает. Новый сервер лёг — счёт с начала.
// Мутация: не закрывать / считать новый сервер незаработавшей заменой → красный.
#[tokio::test]
async fn user_server_closes_episode() {
    let h = auto_module("fv-auto-user-close", |_| true).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    assert_swapped(&auto_end(&h, &mut events).await);
    user_server(&h, "waiting");
    changed(&h, SWAP_ID);
    while swap_items(&h)[0].get("closed").is_none() {
        recv_timeout(&mut events, "запись закрыта").await;
    }
    assert_eq!(swap_items(&h)[0].get("verdict"), None);
    assert_eq!(auto_row(&h, SWAP_ID).await.get("nextIn"), None);
    assert_eq!(m.stop().await, exit::OK);

    // После перезапуска: сведение и исполнитель прочли туннели по разу, и больше ничего не происходит.
    let mut reads = h.hits("GET", "/tunnels");
    let m = h.started().await;
    for _ in 0..2 {
        recv_timeout(&mut reads, "GET /tunnels старта").await;
    }
    while events.try_recv().is_ok() {}
    let before = h.fake.requests().len();
    changed(&h, SWAP_ID);
    wait_event_reason(&mut events, "tunnel_changed").await;
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_started").await;
    let seen = h.fake.requests().split_off(before);
    let started = seen.iter().position(|r| r.body["reason"] == "get_warp_started").unwrap();
    // Сведение по `tunnel.changed` и исполнитель по `failed`.
    assert_eq!(seen[..started].iter().filter(|r| r.method == "GET").count(), 2);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    let last = scout_runs(&log).pop().unwrap();
    assert_eq!((&last["max_candidates"], &last["exclude_endpoints"]), (&json!(400), &json!([USER])));
    assert_eq!(swap_items(&h)[0].get("verdict"), None);
    assert_eq!(m.stop().await, exit::OK);
}

// B41, B67, B69: ядро не сказало ни об исходе `PUT`, ни о туннеле. Смена — в истории, сервер второй раз не
// берётся, а применилась ли она, говорит следующее чтение: да — итог ставит проверка и город известен, нет —
// запись закрыта. Мутация: записи нет / сервер не запомнен → красный.
#[tokio::test]
async fn unknown_put_is_remembered() {
    for applied in [true, false] {
        let h = auto_module(&format!("fv-auto-unknown-{applied}"), |_| true).await;
        let [first, next] = [0, 1].map(|n| vec![scout_hit(THREE[n], 20, "FRA", "DE")]);
        // Первый сервер найден подбором: уходит и новая маскировка.
        let log = install_scout_runs(&h, &[vec![scout_done(400)], first, next]);
        let err = json!({"code": "internal", "message": "сбой"});
        h.fake.rule("PUT", "/tunnels/", 502, err.clone());
        let (fake, once) = (h.fake.clone(), AtomicBool::new(false));
        h.fake.on("PUT", "/tunnels/", move |_| {
            if !once.swap(true, Ordering::SeqCst) {
                fake.rule("GET", "/tunnels", 500, err.clone());
            }
        });
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        let known = |h: &H| [h.disk::<Value>()["places"].clone(), h.disk::<Value>()["masks"].clone()];
        let before = known(&h);
        goes_down(&h, SWAP_ID);
        wait_event_reason(&mut events, "get_warp_finished").await;
        phase_is(&h, &mut events, SWAP_ID, "idle").await;
        let item = swap_items(&h).remove(0);
        assert_eq!((&item["newEndpoint"], item.get("verdict")), (&json!(THREE[0]), None), "{item}");
        assert_eq!(item["unsure"], true);
        assert_eq!(auto_row(&h, SWAP_ID).await["swaps"][0].get("unsure"), None, "страницу не касается");
        assert_eq!(known(&h), before, "встал ли новый сервер, неизвестно");
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        core_set(&h, SWAP_ID, |t| {
            if !applied {
                t["peer"]["endpoint"] = json!(OLD);
            }
            set_check(t, "down", Some("no_link"));
        });
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        auto_end(&h, &mut events).await;
        let item = swap_items(&h).remove(0);
        let last = scout_runs(&log).pop().unwrap();
        assert_eq!((item.get("unsure"), item.get("closed")), (None, None), "{item}");
        if applied {
            assert_eq!(item["verdict"], "not_working");
            assert_eq!(swap_items(&h)[1]["oldColo"], "FRA");
            assert_eq!(last["exclude_endpoints"], json!([THREE[0]]));
        } else {
            assert_eq!((&item["oldEndpoint"], &item["newEndpoint"]), (&json!(OLD), &json!(THREE[1])));
            assert_eq!((swap_items(&h).len(), &h.disk::<Value>()["swaps"][SWAP_ID]["total"]), (1, &json!(1)));
            assert_eq!(last["exclude_endpoints"], json!([THREE[0], OLD]));
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B69: первый сервер операции молчит, исход второго `PUT` неизвестен; второй не встал, а первый ожил — его
// запись цела и получила итог. Встал второй — смена одна, как и без сбоя. Мутация: сразу слить записи / не
// снимать неприменённую → красный.
#[tokio::test]
async fn unknown_second_put_keeps_the_first() {
    for applied in [true, false] {
        let h = auto_module(&format!("fv-auto-unknown2-{applied}"), |_| false).await;
        let hits = [0, 1].map(|n| scout_hit(THREE[n], 20, "FRA", "DE"));
        install_scout_lines(&h, &hits);
        let (fake, puts) = (h.fake.clone(), AtomicUsize::new(0));
        h.fake.on("PUT", "/tunnels/", move |_| {
            if puts.fetch_add(1, Ordering::SeqCst) == 1 {
                let err = json!({"code": "internal", "message": "сбой"});
                fake.rule("PUT", "/tunnels/", 502, err.clone());
                fake.rule("GET", "/tunnels", 500, err);
            }
        });
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        auto_end(&h, &mut events).await;
        assert_eq!(swap_items(&h).len(), 2);
        let stays = THREE[usize::from(applied)];
        core_set(&h, SWAP_ID, |t| {
            t["peer"]["endpoint"] = json!(stays);
            set_check(t, "ok", None);
        });
        check_event(&h, SWAP_ID, CheckEvent::Recovered);
        while swap_items(&h).len() != 1 {
            recv_timeout(&mut events, "записи сведены").await;
        }
        let item = swap_items(&h).remove(0);
        assert_eq!(
            (&item["oldEndpoint"], &item["newEndpoint"], &item["verdict"]),
            (&json!(OLD), &json!(stays), &json!("works")),
            "{item}"
        );
        assert_eq!((item.get("unsure"), item.get("closed")), (None, None), "{item}");
        assert_eq!(h.disk::<Value>()["swaps"][SWAP_ID]["total"], 1);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67, B69: ядро отвергло сервер либо ответило сбоем, а перечитывание показало прежний: смены не было —
// ни записи, ни «уже пробовали». Мутация: не снимать отвергнутый адрес / писать и такую → красный.
#[tokio::test]
async fn refused_put_leaves_no_trace() {
    for status in [400, 502] {
        let h = auto_module(&format!("fv-auto-put-{status}"), |_| true).await;
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        h.fake.rule("PUT", "/tunnels/", status, json!({"code": "invalid", "message": "нет"}));
        let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        for _ in 0..2 {
            goes_down(&h, SWAP_ID);
            let row = auto_end(&h, &mut events).await;
            assert_eq!((&row["lastAttempt"]["result"], &row["total"]), (&json!("failed"), &json!(0)), "{row}");
        }
        assert_eq!(h.disk::<Value>().get("swaps"), None);
        assert_eq!(scout_runs(&log)[1]["exclude_endpoints"], json!([OLD]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B66, B67: операцию отменили при `PUT` в пути, и чтение туннелей началось до ответа ядра, а кончилось
// после: прежний адрес в нём — ещё не «сервер сменил человек». Счёт обрыва цел. Мутация: смотреть, идёт
// ли запись, уже после чтения → красный.
#[tokio::test]
async fn stale_read_keeps_the_episode() {
    let mut h = auto_module("fv-auto-stale-read", |_| false).await;
    *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let old = h.tunnels.lock().unwrap().clone();
    core.hold("PUT /tunnels");
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    recv_timeout(&mut core.held, "PUT /tunnels").await;
    core.hold("GET /tunnels");
    assert_eq!(h.post("/api/m/freevpn/get-warp/start", &json!({})).await.0, 409);
    recv_timeout(&mut core.held, "GET /tunnels исполнителя").await;
    core.hold("-");
    core.release.notify_one();
    wait_event_reason(&mut events, "apply_swap").await;
    // Запись кончилась: занятость сняла её же фоновая задача, уже после сообщения.
    wait_event_reason(&mut events, "get_warp_finished").await;
    autoswap_rows(&h).await;
    let mut reads = h.hits("GET", "/tunnels");
    h.fake.rule("GET", "/tunnels", 200, old);
    core.release.notify_one();
    recv_timeout(&mut reads, "чтение кончилось").await;

    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    auto_end(&h, &mut events).await;
    let last = scout_runs(&log).pop().unwrap();
    assert_eq!(
        (&last["max_candidates"], &last["exclude_endpoints"]),
        (&json!(1500), &json!([THREE[0]])),
        "{last}"
    );
    assert_eq!(m.stop().await, exit::OK);
}
