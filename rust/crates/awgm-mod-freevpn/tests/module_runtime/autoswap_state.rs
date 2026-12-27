//! Ресурс состояния автозамены и выключатель.

use super::*;

// ── Автоподмена в `/state` и выключатель (B70) ──

pub(super) async fn autoswap_rows(h: &H) -> Vec<Value> {
    let (s, v) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s, 200, "{v}");
    v["autoswap"].as_array().unwrap_or_else(|| panic!("нет autoswap: {v}")).clone()
}

pub(super) async fn switch(h: &H, id: &str, enabled: bool) -> (u16, Value) {
    h.post("/api/m/freevpn/autoswap", &json!({"tunnelId": id, "enabled": enabled})).await
}

/// Правит файл данных до старта модуля.
pub(super) fn edit_disk(h: &H, edit: impl FnOnce(&mut Value)) {
    let mut disk = h.disk::<Value>();
    edit(&mut disk);
    std::fs::write(h.data(), disk.to_string()).unwrap();
}

/// `n`-я смена: 162.159.192.n → .n+1.
fn swap_record(n: u64) -> Value {
    json!({"at": 1_766_600_000 + n, "auto": true, "cause": "no_link",
        "oldEndpoint": format!("162.159.192.{n}:2408"), "newEndpoint": format!("162.159.192.{}:2408", n + 1),
        "oldColo": "FRA", "colo": "HEL", "pingMs": 34, "verdict": "works"})
}

// B70: строка есть у каждого своего WARP, и с историей, и без неё; новые смены первыми. Время сервера
// без известной площадки — от последней смены, а если адрес с тех пор другой, его нет. Запас истории (B69)
// страница не видит. Мутация: строить список по истории смен / отдавать все записи → красный.
#[tokio::test]
async fn state_lists_every_own_warp() {
    let own = |id: &str, ep: &str| tunnel_json(id, "WARP", ep, Some("freevpn"));
    let list = json!([own("t-rowaaa", OLD), own("t-rowbbb", "162.159.192.3:2408"), own("t-rowccc", OLD), own("t-rowddd", OLD)]);
    let h = gw_module("fv-rows", list).await;
    edit_disk(&h, |d| {
        d["owned"] = json!(["t-rowaaa", "t-rowbbb", "t-rowccc", "t-rowddd"]);
        d["places"] = json!({"t-rowaaa": {"colo": "HEL", "endpoint": OLD, "since": 1_766_600_100}});
        let log = json!({"total": 7, "items": [swap_record(1), swap_record(2)]});
        let full = json!({"total": 30, "items": (1..=22).map(swap_record).collect::<Vec<_>>()});
        d["swaps"] = json!({"t-rowbbb": log, "t-rowddd": full});
        d["autoswapOff"] = json!(["t-rowbbb"]);
    });
    let m = h.started().await;
    let idle = |id: &str, enabled: bool, total: u32, swaps: Value| {
        json!({"tunnelId": id, "enabled": enabled, "phase": "idle", "total": total, "swaps": swaps})
    };
    let with_since = |mut row: Value, since: u64| {
        row["since"] = json!(since);
        row
    };
    let swaps = json!([swap_record(2), swap_record(1)]);
    assert_eq!(
        autoswap_rows(&h).await,
        [
            with_since(idle("t-rowaaa", true, 0, json!([])), 1_766_600_100),
            with_since(idle("t-rowbbb", false, 7, swaps), 1_766_600_002),
            idle("t-rowccc", true, 0, json!([])),
            idle("t-rowddd", true, 30, (3..=22).rev().map(swap_record).collect()),
        ]
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B70: у чужого WARP и у своего туннеля с другим сервером автоподмены нет; удалённый туннель уходит из
// списка. Мутация: `own_warp` без условия `owned` либо `is_warp` / не убирать удалённый → красный.
#[tokio::test]
async fn foreign_warp_absent() {
    let foreign = tunnel_json("t-rowfor", "Чужой WARP", OLD, None);
    let mut plain = tunnel_json("t-rowpln", "Свой, не WARP", "203.0.113.5:51820", Some("freevpn"));
    plain["peer"]["publicKey"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=");
    let h = gw_module("fv-rows-foreign", json!([foreign, plain, own_warp_tunnel(OLD)])).await;
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    let rows = autoswap_rows(&h).await;
    assert_eq!(rows.iter().map(|r| r["tunnelId"].clone()).collect::<Vec<_>>(), [json!(SWAP_ID)]);
    for id in ["t-rowfor", "t-rowpln", "t-nosuch"] {
        let (s, v) = switch(&h, id, false).await;
        assert_eq!((s, &v["code"]), (400, &json!("freevpn.invalid_input")), "{id}: {v}");
    }
    assert_eq!(h.disk::<Value>().get("autoswapOff"), None);
    h.fake.emit(CoreEvent::TunnelDeleted { id: SWAP_ID.parse().unwrap() });
    wait_event_reason(&mut events, "tunnel_deleted").await;
    assert_eq!(autoswap_rows(&h).await, Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B70: выключатель переживает перезапуск, и страница о нём узнаёт. Мутация: держать в памяти / не
// публиковать → красный.
#[tokio::test]
async fn switch_persists_and_publishes() {
    let h = gw_module("fv-switch", json!([own_warp_tunnel(OLD)])).await;
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    let (s, v) = switch(&h, SWAP_ID, false).await;
    assert_eq!((s, &v["tunnelId"], &v["enabled"]), (200, &json!(SWAP_ID), &json!(false)), "{v}");
    wait_event_reason(&mut events, "autoswap_switched").await;
    assert_eq!(autoswap_rows(&h).await, [v]);
    assert_eq!(m.stop().await, exit::OK);

    let m = h.started().await;
    assert_eq!(autoswap_rows(&h).await[0]["enabled"], false);
    let (s, v) = switch(&h, SWAP_ID, true).await;
    assert_eq!((s, &v["enabled"]), (200, &json!(true)), "{v}");
    assert_eq!(h.disk::<Value>().get("autoswapOff"), None);
    assert_eq!(m.stop().await, exit::OK);
}

// B70. Мутация: не сравнивать со старым значением → красный.
#[tokio::test]
async fn switch_same_value_writes_nothing() {
    let h = gw_module("fv-switch-same", json!([own_warp_tunnel(OLD)])).await;
    let m = h.started().await;
    let before = std::fs::metadata(h.data()).unwrap().modified().unwrap();
    let mut events = h.hits("POST", "/events");
    let (s, v) = switch(&h, SWAP_ID, true).await;
    assert_eq!((s, &v["enabled"]), (200, &json!(true)), "{v}");
    assert_eq!(std::fs::metadata(h.data()).unwrap().modified().unwrap(), before);
    let (s, _) = switch(&h, SWAP_ID, false).await;
    assert_eq!(s, 200);
    // Первое сообщение — уже о настоящей смене.
    wait_event_reason(&mut events, "autoswap_switched").await;
    let after = std::fs::metadata(h.data()).unwrap().modified().unwrap();
    let (s, _) = switch(&h, SWAP_ID, false).await;
    assert_eq!(s, 200);
    assert_eq!(std::fs::metadata(h.data()).unwrap().modified().unwrap(), after);
    assert_eq!(m.stop().await, exit::OK);
    let mut extra = 0;
    while let Ok(ev) = events.try_recv() {
        extra += usize::from(ev.body["reason"] == "autoswap_switched");
    }
    assert_eq!(extra, 0);
}

// B67, B70: у выключенного лежащий туннель никто не трогает; включили — поиск начинается сразу, а не
// через полторы минуты. Мутация: ждать следующего события → красный.
#[tokio::test]
async fn enable_on_down_tunnel_starts_search() {
    let h = auto_module("fv-switch-on", |_| true).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    edit_disk(&h, |d| {
        d["owned"] = json!([SWAP_ID]);
        d["autoswapOff"] = json!([SWAP_ID]);
    });
    let m = h.started().await;
    let mut reads = h.hits("GET", "/tunnels");
    goes_down(&h, SWAP_ID);
    settled(&h, &mut reads, 1).await;
    assert_eq!(scout_runs_or_none(&log), 0);
    let mut events = h.hits("POST", "/events");
    let (s, v) = switch(&h, SWAP_ID, true).await;
    assert_eq!(s, 200, "{v}");
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_eq!(put_bodies(&h).len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B67, B70: выключили — идущий поиск отменён, туннель не тронут. Мутация: выключатель исполнителя не
// будит → красный.
#[tokio::test]
async fn switch_off_cancels_swap() {
    let h = auto_module("fv-switch-off", |_| true).await;
    let (_, _gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    let (s, v) = switch(&h, SWAP_ID, false).await;
    assert_eq!((s, &v["enabled"]), (200, &json!(false)), "{v}");
    wait_event_reason(&mut events, "get_warp_finished").await;
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B69, B70: сервер поставлен автоподменой, её выключили — итог в истории всё равно появится. Мутация:
// выключенные пропускать целиком → красный.
#[tokio::test]
async fn switched_off_still_gets_verdict() {
    let h = auto_module("fv-switch-verdict", |_| true).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    let (s, _) = switch(&h, SWAP_ID, false).await;
    assert_eq!(s, 200);
    assert_eq!(swap_items(&h)[0].get("verdict"), None);
    goes_down(&h, SWAP_ID);
    verdict_is(&h, &mut events, "not_working").await;
    let mut reads = h.hits("GET", "/tunnels");
    settled(&h, &mut reads, 0).await;
    assert_eq!((scout_runs(&log).len(), put_bodies(&h).len()), (1, 1));
    assert_eq!(m.stop().await, exit::OK);
}

// B66, B70: пока один туннель ищет, второй ждёт очереди; пустой поиск виден как последняя попытка со
// счётом до следующей. Удачная смена её убирает. Мутация: `queued`/`nextIn` не отдавать / не убирать
// `lastAttempt` → красный.
#[tokio::test]
async fn state_follows_search() {
    let mut second = own_warp_tunnel(OLD);
    second["id"] = json!("t-swpbbb");
    let mut h = gw_module("fv-rows-phase", json!([own_warp_tunnel(OLD), second])).await;
    h.waits.connect = WAIT_SHORT;
    let (_, gate) = install_gated_scout(&h, &scout_done(400));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    goes_down(&h, "t-swpbbb");
    phase_is(&h, &mut events, "t-swpbbb", "queued").await;
    let rows = autoswap_rows(&h).await;
    assert_eq!((&rows[0]["phase"], &rows[1]["phase"]), (&json!("running"), &json!("queued")), "{rows:?}");
    assert_eq!((rows[0].get("nextIn"), rows[1].get("nextIn")), (None, None));

    // Второй ожил — поиск ему не нужен; у первого кончаются оба поиска, и с подбором маскировки.
    core_set(&h, "t-swpbbb", |t| set_check(t, "ok", None));
    check_event(&h, "t-swpbbb", CheckEvent::Recovered);
    phase_is(&h, &mut events, "t-swpbbb", "idle").await;
    // Подменять помощника можно, только когда первый уже запущен.
    let waiting = open_gate(&gate).await;
    install_scout_lines(&h, &[scout_done(400)]);
    drop(waiting);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    let rows = autoswap_rows(&h).await;
    let at = rows[0]["lastAttempt"]["at"].clone();
    assert!(at.as_u64().unwrap() > 1_700_000_000, "{at}");
    assert_eq!(
        rows[0],
        json!({"tunnelId": SWAP_ID, "enabled": true, "phase": "idle", "nextIn": 1, "total": 0, "swaps": [],
            "lastAttempt": {"at": at, "cause": "no_link", "result": "empty",
                "errorCode": "freevpn.no_working_attempt"}})
    );
    assert_eq!((rows[1].get("nextIn"), rows[1].get("lastAttempt")), (None, None));

    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    auto_end(&h, &mut events).await;
    let rows = autoswap_rows(&h).await;
    assert_eq!((rows[0].get("lastAttempt"), &rows[0]["total"]), (None, &json!(1)), "{rows:?}");
    assert_eq!(m.stop().await, exit::OK);
}

// B62, B70: `/state` после автоподмены не содержит ни ключей, ни токенов. Мутация: отдать в строке
// счёт туннеля → красный.
#[tokio::test]
async fn state_has_no_secrets() {
    let h = auto_module("fv-rows-secrets", |_| true).await;
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    let (_, v) = h.get("/api/m/freevpn/state").await;
    assert_eq!(v["autoswap"][0]["total"], 1, "{v}");
    let text = v.to_string();
    for (tok, seed) in [("tok-gw-prim", 81u8), ("tok-gw-scan", 82)] {
        assert!(!text.contains(tok), "токен в /state");
        let acct = sample_acct("x", tok, [seed; 32]);
        assert!(!text.contains(&acct.private_key), "ключ в /state");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B49, B70: 20 туннелей с полной историей — ответ целый, а в шину уходит только повод перечитать.
// Мутация: слать строки `autoswap` событием → красный.
#[tokio::test]
async fn state_bounded() {
    let ids: Vec<String> = (0..20).map(|n| format!("t-manyx{}", char::from(b'a' + n))).collect();
    let list: Vec<Value> =
        ids.iter().map(|id| tunnel_json(id, "WARP", "162.159.192.21:2408", Some("freevpn"))).collect();
    let h = gw_module("fv-rows-many", json!(list)).await;
    edit_disk(&h, |d| {
        d["owned"] = json!(ids);
        let items: Vec<Value> = (1..=20).map(swap_record).collect();
        for id in &ids {
            d["swaps"][id] = json!({"total": 20, "items": items});
        }
    });
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    let rows = autoswap_rows(&h).await;
    assert_eq!(rows.len(), 20);
    assert!(rows.iter().all(|r| r["swaps"].as_array().unwrap().len() == 20 && r["since"] == 1_766_600_020));
    let (s, _) = switch(&h, &ids[0], false).await;
    assert_eq!(s, 200);
    assert_eq!(m.stop().await, exit::OK);
    let mut seen = 0;
    while let Ok(ev) = events.try_recv() {
        seen += 1;
        let size = ev.body.to_string().len();
        assert!(size < 512, "{size} байт в событии {}", ev.body["reason"]);
    }
    assert!(seen > 0);
}

// B67: `down`, но последняя проба удалась — первая удача из двух, сервер ответил: ни запись, ни идущий
// поиск этого сервера не меняют. Поиск отменяет и событие, не дожидаясь записи. Мутация: `wanted` без
// `last.ok` → `PUT` (первый случай) либо поиск не отменён (второй), красный.
#[tokio::test]
async fn first_success_in_down_keeps_server() {
    for by_event in [false, true] {
        let h = auto_module(&format!("fv-auto-first-ok-{by_event}"), |_| true).await;
        let (_, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        wait_event_reason(&mut events, "get_warp_stage").await;
        core_set(&h, SWAP_ID, |t| set_check(t, "down", None));
        if by_event {
            changed(&h, SWAP_ID);
            phase_is(&h, &mut events, SWAP_ID, "idle").await;
        } else {
            drop(open_gate(&gate).await);
            phase_is(&h, &mut events, SWAP_ID, "idle").await;
        }
        assert_eq!(auto_row(&h, SWAP_ID).await["lastAttempt"]["result"], "cancelled", "{by_event}");
        assert_eq!(put_bodies(&h), Vec::<Value>::new(), "{by_event}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: автоподмена записала сервер, а kernel его не применил — не успел за срок либо отказал с причиной,
// новой или прежней: модуль возвращает прежний сервер, запись истории о смене снята, следующая серия
// провалов ищет снова. У nativewg проверка на паузу не встаёт, а с вставшим сервером, к которому нет
// маршрута, она уже о новом: там сервер остаётся. Мутации: возвращать только по сроку → один `PUT`
// (`refused`, `same`); не смотреть на `backend` / на `stale` → лишний `PUT` (`nativewg` / `route`); красный.
#[tokio::test]
async fn auto_returns_server_the_core_did_not_apply() {
    for (name, mode, backend, wait, returned) in [
        ("silent", CoreMode::Accepts, "kernel", WAIT_SHORT, true),
        ("refused", CoreMode::Fails { applied: false }, "kernel", WAIT_FOREVER, true),
        ("same", CoreMode::Fails { applied: false }, "kernel", WAIT_SHORT, true),
        ("nativewg", CoreMode::Fails { applied: false }, "nativewg", WAIT_FOREVER, false),
        ("route", CoreMode::Fails { applied: true }, "kernel", WAIT_FOREVER, false),
    ] {
        let mut h = auto_module(&format!("fv-auto-not-applied-{name}"), |_| true).await;
        h.waits = Waits { apply: wait, connect: WAIT_SHORT };
        *h.core_mode.lock().unwrap() = mode;
        core_set(&h, SWAP_ID, |t| {
            t["backend"] = json!(backend);
            if name == "same" {
                t["state"] = json!("error");
                t["reason"] = json!(CORE_REFUSAL);
            }
        });
        let log = install_scout_runs(
            &h,
            &[vec![scout_hit(THREE[0], 20, "FRA", "DE")], vec![scout_hit(THREE[1], 20, "FRA", "DE")]],
        );
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        let row = auto_end(&h, &mut events).await;
        assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.tunnel_error", "{name}: {row}");
        if !returned {
            assert_eq!(written_endpoints(&h), pairs("PUT", &THREE[..1]), "{name}");
            assert_eq!(swap_items(&h).len(), 1, "{name}");
            assert_eq!(m.stop().await, exit::OK);
            continue;
        }
        assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], OLD]), "{name}");
        assert_eq!(swap_items(&h), Vec::<Value>::new(), "{name}");
        assert_eq!(h.tunnels.lock().unwrap()[0]["peer"]["endpoint"], OLD, "{name}");

        goes_down(&h, SWAP_ID);
        auto_end(&h, &mut events).await;
        assert_eq!(scout_runs(&log).len(), 2, "{name}: следующая серия ищет снова");
        assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], OLD, THREE[1], OLD]), "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B66: ядро не применяет ни одной правки. Поиск — на первых трёх сериях, дальше на каждой шестой: за
// пятнадцать серий пять операций, по записи и возврату на каждую. Мутация: отказ после записи не считать
// негодной сменой → поиск на каждой серии, красный.
#[tokio::test]
async fn refusing_core_is_not_written_to_every_series() {
    let mut h = auto_module("fv-auto-refusing", |_| true).await;
    h.waits.apply = WAIT_FOREVER;
    *h.core_mode.lock().unwrap() = CoreMode::Fails { applied: false };
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    let mut searched = Vec::new();
    let mut next = json!(1);
    for n in 1..=15 {
        goes_down(&h, SWAP_ID);
        let row = if next == 1 {
            searched.push(n);
            auto_end(&h, &mut events).await
        } else {
            loop {
                let row = auto_row(&h, SWAP_ID).await;
                if row["nextIn"] != next {
                    break row;
                }
                recv_timeout(&mut events, "серия сочтена").await;
            }
        };
        next = row["nextIn"].clone();
    }
    assert_eq!(searched, [1, 2, 3, 9, 15]);
    assert_eq!(count(&h, "PUT", "/tunnels"), 2 * searched.len());
    assert_eq!(m.stop().await, exit::OK);
}

// B68: связь есть (`skipped_place`), свободного ключа нет — поиск ключом самого туннеля идёт один раз
// за обрыв, дальше поисков нет: `nextIn` пуст уже после него, а на следующих сериях `/state` не говорит,
// что поиск идёт. При `no_link` ничего не меняется. Мутации: не смотреть на причину / не считать поиск →
// второй запуск помощника; `halted` со второй серии → `nextIn` 1; `is_quiet` всегда `false` → `running`,
// красный.
#[tokio::test]
async fn own_key_search_runs_once_while_link_is_up() {
    let mut h = auto_module("fv-auto-own-key-once", |_| true).await;
    FetchServer::install(&mut h, |_| (200, reg_ok_json("new-reg", "tok-new")));
    edit_disk(&h, |d| {
        d.as_object_mut().unwrap().remove("scanAccount");
    });
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("skipped_place")));
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.no_working_attempt", "{row}");
    assert_eq!(row.get("nextIn"), None, "{row}");
    // Поиск — несколько запусков помощника: с маскировкой и без.
    let runs = scout_runs(&log).len();

    // Операция началась, но ключ ещё не выбран.
    core.hold("GET /ndms/interfaces");
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    recv_timeout(&mut core.held, "GET /ndms/interfaces").await;
    assert_eq!(auto_row(&h, SWAP_ID).await["phase"], "idle");
    core.hold("-");
    core.release.notify_one();
    let row = loop {
        let row = auto_row(&h, SWAP_ID).await;
        if row["lastAttempt"]["errorCode"] == "freevpn.key_in_use" {
            break row;
        }
        recv_timeout(&mut events, "ключа нет").await;
    };
    assert_eq!((scout_runs(&log).len(), row.get("nextIn")), (runs, None), "{row}");

    goes_down(&h, SWAP_ID);
    while auto_row(&h, SWAP_ID).await["lastAttempt"]["errorCode"] == "freevpn.key_in_use" {
        recv_timeout(&mut events, "поиск кончился").await;
    }
    assert!(scout_runs(&log).len() > runs, "связи не было");
    assert_eq!(m.stop().await, exit::OK);
}

// B67: туннель или его проверку выключили до итога смены — запись истории закрыта, и дальше
// `tunnel.changed` туннели для неё не читает; проверка выключена — обрыв забыт. Мутация: не закрывать
// запись → лишнее чтение на каждое событие; `off` без ветви → `nextIn` остаётся; красный.
#[tokio::test]
async fn disabled_tunnel_closes_the_record_and_off_forgets_the_outage() {
    for off in ["tunnel", "check"] {
        let h = auto_module(&format!("fv-auto-disabled-{off}"), |_| true).await;
        // Своих `tunnel.changed` ядро не шлёт: все они — из теста.
        *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
        install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        auto_end(&h, &mut events).await;
        assert_eq!(swap_items(&h)[0].get("closed"), None, "{off}");
        core_set(&h, SWAP_ID, |t| match off {
            "tunnel" => t["enabled"] = json!(false),
            _ => set_check(t, "off", None),
        });
        changed(&h, SWAP_ID);
        // Прочли оба: сведение с ядром и исполнитель автоподмены.
        let mut converged = false;
        while !converged || swap_items(&h)[0].get("closed").is_none() {
            converged |= recv_timeout(&mut events, "запись закрыта").await.body["reason"] == "tunnel_changed";
        }
        // Дальше сведение читает по разу на событие, исполнитель — только на чужую серию провалов.
        let mut reads = h.hits("GET", "/tunnels");
        for _ in 0..3 {
            changed(&h, SWAP_ID);
            recv_timeout(&mut reads, "чтение сведения").await;
            // События, пришедшие за время сведения, слились бы в одно.
            wait_event_reason(&mut events, "tunnel_changed").await;
        }
        check_event(&h, "t-barrie", CheckEvent::Failed);
        recv_timeout(&mut reads, "чтение исполнителя").await;
        tokio::time::sleep(WAIT_SHORT).await;
        assert!(reads.try_recv().is_err(), "{off}: лишнее чтение");
        assert_eq!(m.stop().await, exit::OK);
    }

    let h = auto_module("fv-auto-check-off", |_| true).await;
    install_scout_lines(&h, &[scout_done(400)]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(row["nextIn"], 1, "{row}");
    core_set(&h, SWAP_ID, |t| set_check(t, "off", None));
    changed(&h, SWAP_ID);
    while auto_row(&h, SWAP_ID).await.get("nextIn").is_some() {
        recv_timeout(&mut events, "обрыв забыт").await;
    }
    assert_eq!(m.stop().await, exit::OK);
}
