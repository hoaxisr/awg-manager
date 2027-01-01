//! Кнопка «Сменить сервер» у работающего туннеля (B88).

use super::*;

/// Туннель на `OLD` с проверкой в состоянии `check`, нынешний сервер отвечает за `now` мс.
async fn module(name: &str, check: &str, now: Option<u32>, answers: impl Fn(&str) -> bool + Send + Sync + 'static) -> H {
    let mut h = auto_module(name, answers).await;
    edit_disk(&h, |d| d["owned"] = json!([SWAP_ID]));
    core_set(&h, SWAP_ID, |t| set_check(t, check, (check == "down").then_some("no_link")));
    h.pinger = tunnel_ping(now);
    h
}

// B88: работающему туннелю — только сервер быстрее. Лежащему, с выключенной проверкой без ответа на замер и
// серверу, который назвал человек, — без сравнения. Мутации: сравнивать всегда; не сравнивать; неизмеренному при
// идущей проверке менять → красный.
#[tokio::test]
async fn button_keeps_a_working_server_unless_a_faster_one_is_found() {
    for (name, check, now, named, code) in [
        ("worse", "ok", Some(24), false, Some("freevpn.no_faster_server")),
        ("failing", "failing", Some(24), false, Some("freevpn.no_faster_server")),
        ("better", "ok", Some(25), false, None),
        ("silent", "ok", None, false, Some("freevpn.ping_failed")),
        ("down", "down", Some(1), false, None),
        ("unchecked", "off", Some(24), false, Some("freevpn.no_faster_server")),
        ("unchecked-silent", "off", None, false, None),
        ("named", "ok", Some(1), true, None),
    ] {
        let h = module(&format!("fv-faster-{name}"), check, now, |_| true).await;
        install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
        // Автоподмена лежащего не вмешивается.
        edit_disk(&h, |d| d["autoswapOff"] = json!([SWAP_ID]));
        let m = h.started().await;
        let disk = h.disk::<Value>();
        let mut body = json!({"targetId": SWAP_ID});
        if named {
            body["endpoints"] = json!([THREE[0]]);
        }
        let gw = run_get_warp(&h, body).await;
        assert_eq!(gw["errorCode"].as_str(), code, "{name}: {gw}");
        if code.is_some() {
            assert_eq!((gw["stage"].as_str(), h.disk::<Value>(), written_endpoints(&h)), (Some("failed"), disk, vec![]), "{name}");
        } else {
            assert_eq!((gw["stage"].as_str(), written_endpoints(&h)), (Some("done"), pairs("PUT", &[THREE[0]])), "{name}");
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B88: быстрые находки туннелю не ответили — он снова на прежнем сервере, смены в истории нет. Лежащему возвращать
// нечего. Мутация: возвращать только автоподмене; снимать только её записи; оставить `result` → красный.
#[tokio::test]
async fn button_returns_the_working_server_if_none_answers() {
    for (check, back) in [("ok", true), ("down", false)] {
        let h = module(&format!("fv-faster-back-{check}"), check, Some(200), |ep| ep == OLD).await;
        edit_disk(&h, |d| d["autoswapOff"] = json!([SWAP_ID]));
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
        assert_eq!((&gw["errorCode"], gw["result"].is_null()), (&json!("freevpn.not_connected"), back), "{gw}");
        let tried = [THREE[0], THREE[1], THREE[2], OLD];
        assert_eq!(written_endpoints(&h), pairs("PUT", &tried[..3 + usize::from(back)]), "{check}");
        assert_eq!(swap_items(&h).len(), usize::from(!back), "{check}");
        assert_eq!(m.stop().await, exit::OK);
    }
}
