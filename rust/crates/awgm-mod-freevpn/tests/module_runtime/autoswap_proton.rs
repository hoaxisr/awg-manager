//! Автозамена сервера туннеля ProtonVPN (B82).

use awgm_mod_freevpn::proton::ProtonServer;

use super::*;
use crate::common::b64_key;

pub(super) fn server(n: u8) -> String {
    format!("203.0.113.{n}0:51820")
}

/// Модуль с туннелем ProtonVPN (`SWAP_ID`) на первом из пяти серверов учётной записи. Движка поиска нет.
pub(super) async fn proton_module(name: &str, answers: impl Fn(&str) -> bool + Send + Sync + 'static) -> H {
    let mut acct = sample_free_proton(91, 4_000_000_000, 3_900_000_000, 1_700_000_000);
    acct.servers = (1..=5u8)
        .map(|n| ProtonServer {
            name: format!("NL-FREE#{n}"),
            country: "NL".to_owned(),
            city: format!("Город {n}"),
            load: 10 * u32::from(n),
            ping_ms: 0,
            endpoint: server(n),
            public_key: b64_key(n),
        })
        .collect();
    let mut t = own_warp_tunnel(&server(1));
    t["publicKey"] = json!(acct.public_key);
    t["peer"]["publicKey"] = json!(b64_key(1));
    let mut h = gw_module_with(name, json!([t]), answers).await;
    h.waits.connect = WAIT_SHORT;
    edit_disk(&h, |d| {
        d["owned"] = json!([SWAP_ID]);
        d["proton"] = serde_json::to_value(&acct).unwrap();
    });
    h
}

pub(super) fn puts(servers: &[u8]) -> Vec<(String, String)> {
    let servers: Vec<String> = servers.iter().map(|n| server(*n)).collect();
    pairs("PUT", &servers.iter().map(String::as_str).collect::<Vec<_>>())
}

/// `n` серий провалов подряд, на которые модуль ничего не пишет.
pub(super) async fn stays_down(h: &H, events: &mut mpsc::UnboundedReceiver<Recorded>, n: usize) {
    searches(events);
    let mut reads = h.hits("GET", "/tunnels");
    for _ in 0..n {
        check_event(h, SWAP_ID, CheckEvent::Failed);
    }
    settled(h, &mut reads, n).await;
    assert_eq!(searches(events), 0);
}

// B82: лёгшему туннелю ставится следующий сервер списка со своим ключом пира, умерший у него — последним;
// ключ, маскировка и проверка туннеля в запись не попадают. История и место — как у WARP. Мутация: порядок
// списка без оглядки на историю / прежний ключ пира / место по коду площадки → красный.
#[tokio::test]
async fn proton_takes_the_next_server() {
    let h = proton_module("fv-pauto-next", |ep| ep == "203.0.113.40:51820").await;
    edit_disk(&h, |d| {
        d["swaps"] = json!({SWAP_ID: {"total": 1, "items": [{"at": 1, "auto": true, "cause": "no_link",
            "oldEndpoint": server(2), "newEndpoint": server(1), "verdict": "works"}]}});
    });
    let (m, mut events) = started_down(&h).await;
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_eq!(written_endpoints(&h), puts(&[3, 4]));
    let body = put_bodies(&h).pop().unwrap();
    assert_eq!(body["peer"]["publicKey"], json!(b64_key(4)));
    assert_eq!([body.get("interface"), body.get("check"), body.get("wan"), body.get("name")], [None; 4], "{body}");

    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    check_event(&h, SWAP_ID, CheckEvent::Recovered);
    verdict_is(&h, &mut events, "works").await;
    let row = auto_row(&h, SWAP_ID).await;
    let last = &row["swaps"][0];
    assert_eq!((&last["newEndpoint"], &last["colo"], &last["auto"]), (&json!(server(4)), &json!("Город 4"), &json!(true)));
    assert_eq!(h.disk::<Value>()["places"][SWAP_ID]["colo"], "Город 4");
    assert_eq!((&row["enabled"], row.get("exhausted")), (&json!(true), None), "{row}");
    assert_eq!(m.stop().await, exit::OK);
}

// B82: три неудачи — остановка до нового повода, сколько бы серий ни пришло; связь вернулась и пропала —
// снова до трёх, и первым не тот, что только что подвёл. Мутация: предела нет / счёт не сбрасывать → красный.
#[tokio::test]
async fn proton_stops_after_three_servers() {
    let h = proton_module("fv-pauto-three", |_| false).await;
    let (m, mut events) = started_down(&h).await;
    let row = auto_end(&h, &mut events).await;
    assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.not_connected", "{row}");
    assert_eq!(written_endpoints(&h), puts(&[2, 3, 4]));
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    stays_down(&h, &mut events, 8).await;
    let row = auto_row(&h, SWAP_ID).await;
    assert_eq!((&row["exhausted"], row.get("nextIn")), (&json!(true), None), "{row}");

    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    check_event(&h, SWAP_ID, CheckEvent::Recovered);
    phase_without_exhausted(&h, &mut events).await;
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    assert_eq!(written_endpoints(&h).len(), 6);
    assert_eq!(m.stop().await, exit::OK);
}

// B82: предел держится и тогда, когда поставленный сервер не заработал не сам: ядро не применило ни одной
// правки (`applied: false`) либо не встал маршрут до сервера. После `PUT` проверка на паузе и там и там, но
// дорога цела. Не применённый сервер сменяет прежний, вставший остаётся — и его сменяет следующий. Мутации:
// любую паузу считать стоявшей дорогой → `2, 1, 2, 1…`; после отказа ядра не менять → один `PUT`; красный.
#[tokio::test]
async fn proton_limit_holds_when_the_core_fails() {
    for (applied, written) in [(false, &[2, 1, 3, 1, 4, 1][..]), (true, &[2, 3, 4])] {
        let mut h = proton_module(&format!("fv-pauto-core-{applied}"), |_| true).await;
        h.waits.apply = WAIT_SHORT;
        *h.core_mode.lock().unwrap() = CoreMode::Fails { applied };
        let (m, mut events) = started_down(&h).await;
        for _ in 0..2 {
            auto_end(&h, &mut events).await;
            goes_down(&h, SWAP_ID);
        }
        auto_end(&h, &mut events).await;
        core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
        stays_down(&h, &mut events, 4).await;
        assert_eq!(written_endpoints(&h), puts(written), "{applied}");
        let row = auto_row(&h, SWAP_ID).await;
        assert_eq!((&row["exhausted"], row.get("nextIn")), (&json!(true), None), "{applied}: {row}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B82: дорога стояла — попытки снова есть: ядро назвало причину паузы (`no_link`) либо не работает родитель. Пауза
// без пробы у туннеля с живым родителем — ядро применяет правку, и поводом она не бывает. Мутации: причины
// паузы не спрашивать / не смотреть на родителя → красный.
#[tokio::test]
async fn proton_tries_come_back_after_the_path() {
    for case in ["wan", "parent"] {
        let h = proton_module(&format!("fv-pauto-back-{case}"), |_| false).await;
        with_parent(&h);
        core_set(&h, SWAP_ID, |t| t["wan"] = json!({"tunnel": PARENT}));
        let (m, mut events) = started_down(&h).await;
        auto_end(&h, &mut events).await;
        core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
        stays_down(&h, &mut events, 1).await;
        let mut reads = h.hits("GET", "/tunnels");
        core_set(&h, SWAP_ID, |t| set_unprobed(t, "paused"));
        changed(&h, SWAP_ID);
        settled(&h, &mut reads, 1).await;
        assert_eq!(auto_row(&h, SWAP_ID).await["exhausted"], true, "{case}");
        match case {
            "wan" => core_set(&h, SWAP_ID, |t| set_check(t, "paused", Some("no_link"))),
            _ => core_set(&h, PARENT, |t| t["state"] = json!("error")),
        }
        changed(&h, SWAP_ID);
        phase_without_exhausted(&h, &mut events).await;
        assert_eq!(m.stop().await, exit::OK);
    }
}

async fn phase_without_exhausted(h: &H, events: &mut mpsc::UnboundedReceiver<Recorded>) {
    while auto_row(h, SWAP_ID).await.get("exhausted").is_some() {
        recv_timeout(events, "попытки снова есть").await;
    }
}

// B82: дело в дороге — сервер не меняется: родитель не поднят, удалён, выключен, на паузе или сам без связи;
// самому туннелю отказало ядро; WAN лежит (проверка на паузе); сервер отвечает, а не нравится проверке.
// Родитель жив — меняется, и путь в запись не попадает. Мутации: не смотреть на родителя / на состояние
// туннеля / на причину провала → красный.
#[tokio::test]
async fn proton_keeps_server_when_the_path_is_down() {
    let parent = |h: &H, edit: fn(&mut Value)| core_set(h, PARENT, edit);
    type Edit = fn(&H, &dyn Fn(&H, fn(&mut Value)));
    let cases: [(&str, bool, Edit); 10] = [
        ("alive", true, |_, _| {}),
        ("unprobed", true, |h, p| p(h, |t| set_unprobed(t, "ok"))),
        ("gone", false, |h, _| core_set(h, SWAP_ID, |t| t["wan"] = json!({"tunnel": "t-missin"}))),
        ("error", false, |h, p| p(h, |t| t["state"] = json!("error"))),
        ("off", false, |h, p| p(h, |t| t["enabled"] = json!(false))),
        ("paused", false, |h, p| p(h, |t| set_check(t, "paused", None))),
        ("silent", false, |h, p| p(h, |t| set_check(t, "failing", Some("no_link")))),
        ("refused", false, |h, _| {
            core_set(h, SWAP_ID, |t| {
                t["state"] = json!("error");
                t["reason"] = json!("родительский туннель не поднят");
                set_unprobed(t, "paused");
            });
        }),
        ("wan", false, |h, _| core_set(h, SWAP_ID, |t| set_check(t, "paused", Some("no_link")))),
        ("linked", false, |h, _| core_set(h, SWAP_ID, |t| set_check(t, "down", Some("not_warp")))),
    ];
    for (name, swapped, edit) in cases {
        let h = proton_module(&format!("fv-pauto-path-{name}"), |_| true).await;
        with_parent(&h);
        core_set(&h, SWAP_ID, |t| {
            t["wan"] = json!({"tunnel": PARENT});
            set_check(t, "down", Some("no_link"));
        });
        edit(&h, &parent);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        if swapped {
            check_event(&h, SWAP_ID, CheckEvent::Failed);
            assert_swapped(&auto_end(&h, &mut events).await);
            assert_eq!(written_endpoints(&h), puts(&[2]), "{name}");
            assert_eq!(put_bodies(&h)[0].get("wan"), None);
        } else {
            stays_down(&h, &mut events, 4).await;
            assert_eq!(put_bodies(&h), Vec::<Value>::new(), "{name}");
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B82: дорога пропала, пока операция ждала связи с новым сервером, — следующий уже не ставится.
// Мутация: после первой записи о родителе не спрашивать → красный.
#[tokio::test]
async fn proton_stops_when_the_parent_falls_midway() {
    let mut h = proton_module("fv-pauto-midway", |_| false).await;
    h.waits.connect = WAIT_FOREVER;
    with_parent(&h);
    core_set(&h, SWAP_ID, |t| t["wan"] = json!({"tunnel": PARENT}));
    let (m, mut events) = started_down(&h).await;
    first_hit_placed(&h, &mut events).await;
    core_set(&h, PARENT, |t| t["state"] = json!("error"));
    changed(&h, PARENT);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    assert_eq!(written_endpoints(&h), puts(&[2]));
    assert_eq!(m.stop().await, exit::OK);
}

// B82: выключатель — тот же, что у WARP. Мутация: ручке не показывать туннели ProtonVPN → красный.
#[tokio::test]
async fn proton_switch_works() {
    let h = proton_module("fv-pauto-switch", |_| true).await;
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    assert_eq!(switch(&h, SWAP_ID, false).await.0, 200);
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    stays_down(&h, &mut events, 2).await;
    assert_eq!(auto_row(&h, SWAP_ID).await["enabled"], false);
    assert_eq!(switch(&h, SWAP_ID, true).await.0, 200);
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_eq!(written_endpoints(&h), puts(&[2]));
    assert_eq!(m.stop().await, exit::OK);
}

// B82: ключ туннеля автоподмена не меняет, поэтому с истёкшим и с прежним серверы не перебираются.
// Мутация: срок / ключ не сверять → красный.
#[tokio::test]
async fn proton_with_a_bad_key_keeps_server() {
    for (name, field, value, code) in [
        ("expired", "certExpiresUnix", json!(1_700_000_001), "freevpn.proton_key_expired"),
        ("other", "publicKey", json!(b64_key(77)), "freevpn.conflict"),
    ] {
        let h = proton_module(&format!("fv-pauto-key-{name}"), |_| true).await;
        edit_disk(&h, |d| {
            if name == "other" {
                d["proton"]["oldKeys"] = json!([d["proton"]["publicKey"]]);
            }
            d["proton"][field] = value;
        });
        // Ядро отвергает и перевод на новый ключ: туннель остаётся на прежнем.
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        h.fake.rule("PUT", "/tunnels/", 409, json!({"code": "conflict", "message": "занят"}));
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        let row = auto_end(&h, &mut events).await;
        assert_eq!(row["lastAttempt"]["errorCode"], code, "{name}: {row}");
        assert!(!written_endpoints(&h).contains(&puts(&[2])[0]), "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B82: сервер, который ядро не применило, сменяет прежний — со своим ключом пира. Мутация: вернуть адрес с
// ключом нового сервера → красный.
#[tokio::test]
async fn proton_returned_server_has_its_own_key() {
    let mut h = proton_module("fv-pauto-return", |_| true).await;
    h.waits.apply = WAIT_FOREVER;
    *h.core_mode.lock().unwrap() = CoreMode::Fails { applied: false };
    let (m, mut events) = started_down(&h).await;
    auto_end(&h, &mut events).await;
    assert_eq!(written_endpoints(&h), puts(&[2, 1]));
    let keys: Vec<Value> = put_bodies(&h).into_iter().map(|b| b["peer"]["publicKey"].clone()).collect();
    assert_eq!(keys, [json!(b64_key(2)), json!(b64_key(1))]);
    assert_eq!(m.stop().await, exit::OK);
}
