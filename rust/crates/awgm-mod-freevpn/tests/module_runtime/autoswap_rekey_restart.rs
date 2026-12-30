//! Один новый ключ за обрыв и через перезапуск модуля (B68, R125).

use super::*;

/// Три других сервера: поставленный перед перезапуском поиск не берёт.
fn other_hits() -> Vec<Value> {
    (1..4).map(|n| scout_hit(&format!("162.159.193.{n}:2408"), 20, "FRA", "DE")).collect()
}

fn renewed(h: &H) -> bool {
    h.disk::<ModuleData>().renewed_keys.contains(SWAP_ID)
}

// R125: ключ получен, модуль перезапущен посреди обрыва — туннель лежит, и ещё три сервера молчат: регистраций
// не прибавилось. Так же после перезапуска ядра: проверка начинается заново. Связь вернулась — следующему обрыву
// ключ снова положен. Мутации: признак только в памяти / не писать его на диск / снимать по `waiting` / не снимать
// по связи → красный.
#[tokio::test]
async fn one_new_key_per_outage_over_a_restart() {
    for (name, state) in [("fv-rekey-boot-down", "down"), ("fv-rekey-boot-core", "waiting")] {
        let mut h = auto_module(name, |_| false).await;
        let fetch = registrar(&mut h);
        install_scout_lines(&h, &three_hits());
        let (m, mut events) = started_down(&h).await;
        auto_end(&h, &mut events).await;
        assert_eq!((reg_calls(&fetch), renewed(&h)), (1, true), "{state}");
        assert_eq!(m.stop().await, exit::OK);

        install_scout_lines(&h, &other_hits());
        core_set(&h, SWAP_ID, |t| set_check(t, state, Some("no_link")));
        let puts = put_bodies(&h).len();
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        if state == "waiting" {
            goes_down(&h, SWAP_ID);
        }
        auto_end(&h, &mut events).await;
        assert_eq!((put_bodies(&h).len() - puts, reg_calls(&fetch), renewed(&h)), (3, 1, true), "{state}");

        core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
        check_event(&h, SWAP_ID, CheckEvent::Recovered);
        nudged(&h, &mut events, "обрыв кончился", || !renewed(&h)).await;
        install_scout_lines(&h, &three_hits());
        goes_down(&h, SWAP_ID);
        auto_end(&h, &mut events).await;
        assert_eq!(reg_calls(&fetch), 2, "{state}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// R125: обрыв кончается и без модуля, и там, где счёта его ещё нет: связь есть при старте, восстановилась,
// туннель или проверка выключены, выключена автоподмена. Мутации: любой из поводов не снимает признак; без
// обрывов в памяти `tunnel.changed` не читается → красный.
#[tokio::test]
async fn the_outage_ends_without_its_count_in_memory() {
    for case in ["ok", "recovered", "disabled", "check-off", "autoswap-off"] {
        let h = auto_module(&format!("fv-rekey-over-{case}"), |_| false).await;
        edit_disk(&h, |d| d["renewedKeys"] = json!([SWAP_ID]));
        core_set(&h, SWAP_ID, |t| set_check(t, if case == "ok" { "ok" } else { "waiting" }, None));
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        match case {
            "recovered" => {
                core_set(&h, SWAP_ID, |t| set_check(t, "failing", None));
                check_event(&h, SWAP_ID, CheckEvent::Recovered);
            }
            "disabled" => core_set(&h, SWAP_ID, |t| t["enabled"] = json!(false)),
            "check-off" => core_set(&h, SWAP_ID, |t| set_check(t, "off", None)),
            "autoswap-off" => {
                let body = json!({"tunnelId": SWAP_ID, "enabled": false});
                assert_eq!(h.post("/api/m/freevpn/autoswap", &body).await.0, 200);
            }
            _ => {}
        }
        nudged(&h, &mut events, case, || !renewed(&h)).await;
        assert_eq!(m.stop().await, exit::OK);
    }
}

// R125: сервер сменил человек — прежний обрыв о новом ничего не говорит. Мутация: не снимать признак → красный.
#[tokio::test]
async fn a_server_changed_by_the_user_ends_the_outage() {
    let h = auto_module("fv-rekey-over-moved", |_| false).await;
    install_scout_lines(&h, &[]);
    edit_disk(&h, |d| d["renewedKeys"] = json!([SWAP_ID]));
    // Иначе признак снял бы уже старт: связь есть.
    core_set(&h, SWAP_ID, |t| set_check(t, "waiting", None));
    let (m, mut events) = started_down(&h).await;
    auto_end(&h, &mut events).await;
    assert!(renewed(&h));
    core_set(&h, SWAP_ID, |t| {
        t["peer"]["endpoint"] = json!("162.159.195.1:2408");
        set_check(t, "waiting", None);
    });
    nudged(&h, &mut events, "сервер сменён", || !renewed(&h)).await;
    assert_eq!(m.stop().await, exit::OK);
}
