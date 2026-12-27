//! Автозамена: журнал, маскировка, очередь, перезапуск.

use super::*;

/// Сколько строк журнала с `text` прибавилось с прошлого вызова.
pub(super) fn logged(text: &str) -> usize {
    awgm_proto::log::take_lines().iter().filter(|l| l.contains(text)).count()
}

// B67: пока туннель лежит, серия провалов приходит каждые полторы минуты. Поиск не может даже
// начаться — в журнале об этом одна строка на обрыв и причину. Мутация: писать каждый раз → красный.
#[tokio::test]
async fn repeated_refusal_is_logged_once() {
    let h = auto_module("fv-auto-refused", |_| true).await;
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    logged("");
    for lines in [1, 0, 0] {
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        // В очереди; попытка записана.
        wait_event_reason(&mut events, "autoswap").await;
        wait_event_reason(&mut events, "autoswap").await;
        assert_eq!(logged("не началась"), lines);
        let row = autoswap_rows(&h).await.remove(0);
        assert_eq!(
            (&row["lastAttempt"]["result"], &row["lastAttempt"]["errorCode"], &row["nextIn"]),
            (&json!("failed"), &json!("freevpn.scanner_unavailable"), &json!(1))
        );
    }
    // Новый обрыв — новая строка.
    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    check_event(&h, SWAP_ID, CheckEvent::Recovered);
    wait_event_reason(&mut events, "autoswap").await;
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "autoswap").await;
    wait_event_reason(&mut events, "autoswap").await;
    assert_eq!(logged("не началась"), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B65: ядро не приняло список городов. Тот же список второй раз не уходит, пока не сменится или ядро не
// перезапустится; неясный исход повторяется, но строка в журнале одна. Мутация: не помнить отказ → красный.
#[tokio::test]
async fn refused_exclusions_are_not_repeated() {
    for (status, again) in [(422, 0), (502, 1)] {
        let h = auto_module(&format!("fv-check-refused-{status}"), |_| true).await;
        let m = h.started().await;
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        h.fake.rule("PUT", "/tunnels/", status, json!({"code": "x", "message": "нет"}));
        let mut events = h.hits("POST", "/events");
        logged("");
        let mut puts = 0;
        for colo in ["KJA", "WAW"] {
            let (s, v) = h.post("/api/m/freevpn/config", &json!({"excludeColos": [colo]})).await;
            assert_eq!(s, 200, "{v}");
            puts += 1;
            assert_eq!((count(&h, "PUT", "/tunnels"), logged("не поправлена")), (puts, 1), "{colo}");
            for _ in 0..2 {
                changed(&h, SWAP_ID);
                wait_event_reason(&mut events, "tunnel_changed").await;
                puts += again;
            }
            assert_eq!((count(&h, "PUT", "/tunnels"), logged("не поправлена")), (puts, 0), "{colo}");
        }
        h.fake.emit(CoreEvent::Connected { core_version: VERSION.to_owned(), instance_id: "again".to_owned() });
        wait_event_reason(&mut events, "connected").await;
        assert_eq!((count(&h, "PUT", "/tunnels"), logged("не поправлена")), (puts + 1, 1));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: ядро не отдаёт туннели — исполнитель говорит об этом один раз, до первого удачного чтения.
// Мутация: писать на каждое событие → красный.
#[tokio::test]
async fn unread_tunnels_are_logged_once() {
    let h = auto_module("fv-auto-unread", |_| true).await;
    let m = h.started().await;
    let mut reads = h.hits("GET", "/tunnels");
    settled(&h, &mut reads, 0).await;
    logged("");
    for _ in 0..2 {
        h.fake.rule("GET", "/tunnels", 500, json!({"code": "internal", "message": "нет"}));
        settled(&h, &mut reads, 0).await;
        settled(&h, &mut reads, 0).await;
        core_set(&h, SWAP_ID, |_| ());
        settled(&h, &mut reads, 0).await;
        assert_eq!(logged("туннели не прочитаны"), 1);
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B68: ключ основного аккаунта занят самим туннелем, второй записи нет — поиск идёт его же ключом, к
// Cloudflare модуль не ходит. Тем же ключом пользуется ещё один туннель — поиска нет. Мутация: общий
// план ручного запуска / не смотреть на соседа → красный.
#[tokio::test]
async fn auto_never_registers() {
    for shared in [false, true] {
        let mut h = auto_module(&format!("fv-auto-key-{shared}"), |_| true).await;
        let fetch = FetchServer::install(&mut h, |_| (200, reg_ok_json("new-reg", "tok-new")));
        let mut disk = h.disk::<Value>();
        disk.as_object_mut().unwrap().remove("scanAccount");
        std::fs::write(h.data(), disk.to_string()).unwrap();
        if shared {
            let mut other = own_warp_tunnel("162.159.192.7:2408");
            other["id"] = json!("t-samkey");
            h.tunnels.lock().unwrap().as_array_mut().unwrap().push(other);
            core_set(&h, SWAP_ID, |_| ());
        }
        let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        let row = auto_end(&h, &mut events).await;
        if shared {
            assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.key_in_use", "{row}");
            assert!(!log.exists());
            assert_eq!(logged("автоподмена сервера завершилась ошибкой"), 1);
            check_event(&h, SWAP_ID, CheckEvent::Failed);
            auto_end(&h, &mut events).await;
            assert_eq!(logged("автоподмена сервера завершилась ошибкой"), 0);
        } else {
            assert_swapped(&row);
            let key = sample_acct("gw-prim", "tok-gw-prim", [81u8; 32]).private_key.clone();
            assert_eq!(scout_runs(&log)[0]["private_key"], key.as_str());
        }
        assert_eq!(fetch.calls(), Vec::<Value>::new());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: поиск идёт с маскировкой туннеля, а не с общей; подошла — в записи её нет вовсе. Мутация: брать
// общую / слать маскировку всегда → красный.
#[tokio::test]
async fn auto_keeps_own_masking() {
    let h = auto_module("fv-auto-own-mask", |_| true).await;
    core_set(&h, SWAP_ID, |t| {
        for (k, v) in [("jc", 3), ("jmin", 40), ("jmax", 70)] {
            t["interface"]["awg"][k] = json!(v);
        }
    });
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let (s, v) = h.post("/api/m/freevpn/config", &json!({"awg": {"jc": 7}})).await;
    assert_eq!(s, 200, "{v}");
    let config = h.disk::<Value>()["config"].clone();
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_eq!(scout_runs(&log)[0]["awg"]["jc"], 3);
    assert_eq!(put_bodies(&h)[0]["interface"], Value::Null);
    assert_eq!(h.disk::<Value>()["config"], config);
    assert_eq!(m.stop().await, exit::OK);
}

/// Туннель получает ту маскировку, с которой серверы ответили помощнику.
fn assert_mask_of_run(put: &Value, run: &Value) {
    let awg = &put["interface"]["awg"];
    assert_eq!(awg["jc"], run["awg"]["jc"], "{put}");
    // Случайные байты в начале пакета каждый раз свои.
    let fixed = awg["i1"].as_str().unwrap().rsplit("<b 0x").next().unwrap().trim_end_matches('>');
    let sent = run["awg"]["i"][0].as_str().unwrap();
    assert!(fixed.len() > 20 && sent.ends_with(fixed), "{sent}: {put}");
}

// B68: свою маскировку серверы не пропускают — подобранную получает туннель, а общие настройки прежние.
// Мутация: сохранить её в настройках → красный.
#[tokio::test]
async fn auto_adaptive_masking_goes_to_tunnel_only() {
    let h = auto_module("fv-auto-new-mask", |_| true).await;
    let log = install_scout_runs(&h, &[vec![scout_done(400)], vec![scout_hit(THREE[0], 20, "FRA", "DE")]]);
    let m = h.started().await;
    let config = h.disk::<Value>()["config"].clone();
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_mask_of_run(&put_bodies(&h)[0], &scout_runs(&log)[1]);
    assert_eq!(h.disk::<Value>()["config"], config);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: маскировку туннеля движок не принимает — это то же, что «с ней не ответил ни один»: поиск идёт с
// наборами модуля, сработавшую получает туннель, а общие настройки прежние. Мутация: отказ вместо подбора /
// не слать туннелю первый набор → красный.
#[tokio::test]
async fn unfit_masking_is_replaced() {
    for later in [false, true] {
        let h = auto_module(&format!("fv-auto-unfit-{later}"), |_| true).await;
        core_set(&h, SWAP_ID, |t| {
            t["interface"]["awg"]["i1"] = json!(format!("<b 0x{}>", "ab".repeat(1401)));
            t["interface"]["awg"]["randomTrailers"] = json!(true);
        });
        let hit = vec![scout_hit(THREE[0], 20, "FRA", "DE")];
        let log = if later {
            install_scout_runs(&h, &[vec![scout_done(400)], hit])
        } else {
            install_scout_runs(&h, &[hit])
        };
        let m = h.started().await;
        let config = h.disk::<Value>()["config"].clone();
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        assert_swapped(&auto_end(&h, &mut events).await);
        let run = scout_runs(&log).pop().unwrap();
        assert_ne!(run["awg"]["i"][0], "");
        let put = &put_bodies(&h)[0];
        assert_mask_of_run(put, &run);
        assert_eq!(put["interface"]["awg"]["randomTrailers"], true, "поля AWG 3.1 — туннеля");
        assert_eq!(h.disk::<Value>()["config"], config);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B66, B68: у туннеля с негодной маскировкой подбор идёт и в редком поиске: прежняя не ответит никогда.
// Мутация: без подбора → красный.
#[tokio::test]
async fn unfit_masking_is_searched_in_sparse_runs() {
    let h = auto_module("fv-auto-unfit-sparse", |_| true).await;
    core_set(&h, SWAP_ID, |t| {
        t["interface"]["awg"]["i1"] = json!(format!("<b 0x{}>", "ab".repeat(1401)));
    });
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    for n in 1..=8 {
        let ran = scout_runs_or_none(&log);
        let mut reads = h.hits("GET", "/tunnels");
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        if [1, 2, 8].contains(&n) {
            auto_end(&h, &mut events).await;
        } else {
            settled(&h, &mut reads, 1).await;
        }
        if n == 8 {
            let runs = scout_runs(&log).split_off(ran);
            assert!(runs.len() > 1 && runs.iter().all(|r| r["max_candidates"].as_u64() <= Some(150)));
        }
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B67: ответил только сервер в пропускаемом городе. Человеку его предлагают, автоподмена его не берёт, а
// подобранную для него маскировку в настройки не пишет. Мутация: как у ручного запуска → красный.
#[tokio::test]
async fn auto_has_no_fallback() {
    let h = auto_module("fv-auto-no-fallback", |_| true).await;
    install_scout_runs(
        &h,
        &[vec![scout_done(400)], vec![scout_reject(THREE[0], "colo_excluded", 20, "DME"), scout_done(1)]],
    );
    let m = h.started().await;
    let config = h.disk::<Value>()["config"].clone();
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.no_working_attempt", "{row}");
    assert_eq!(h.disk::<Value>()["config"], config);
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B66, B67: туннели — по одному; к своей очереди второй ожил либо его проверка на паузе (упал WAN) — искать
// для него нечего, обрыв на паузе цел. Мутация: не перечитывать после операции / искать, не глядя на
// состояние → красный.
#[tokio::test]
async fn two_down_tunnels_in_turn() {
    for now in ["ok", "paused", "down"] {
        let mut second = own_warp_tunnel("162.159.192.2:2408");
        second["id"] = json!("t-swpbbb");
        second["publicKey"] = json!("другой ключ");
        let list = json!([own_warp_tunnel(OLD), second]);
        let h = gw_module(&format!("fv-auto-two-{now}"), list).await;
        let (log, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        wait_event_reason(&mut events, "get_warp_stage").await;
        let mut reads = h.hits("GET", "/tunnels");
        goes_down(&h, "t-swpbbb");
        settled(&h, &mut reads, 1).await;
        assert_eq!(searches(&mut events), 0, "поиск один");
        if now != "down" {
            core_set(&h, "t-swpbbb", |t| set_check(t, now, None));
        }
        drop(open_gate(&gate).await);
        wait_event_reason(&mut events, "get_warp_finished").await;
        if now != "down" {
            phase_is(&h, &mut events, "t-swpbbb", "idle").await;
            let mut reads = h.hits("GET", "/tunnels");
            settled(&h, &mut reads, 0).await;
            let row = auto_row(&h, "t-swpbbb").await;
            let next = (now == "paused").then(|| json!(1));
            assert_eq!((row.get("nextIn"), row.get("lastAttempt")), (next.as_ref(), None), "{row}");
        } else {
            wait_event_reason(&mut events, "get_warp_started").await;
            drop(open_gate(&gate).await);
            wait_event_reason(&mut events, "get_warp_finished").await;
        }
        let paths: Vec<String> =
            h.fake.requests().into_iter().filter(|r| r.method == "PUT").map(|r| r.path).collect();
        let want = [format!("/tunnels/{SWAP_ID}"), "/tunnels/t-swpbbb".to_owned()];
        assert_eq!(paths, want[..if now == "down" { 2 } else { 1 }]);
        assert_eq!(scout_runs(&log).len(), paths.len(), "{now}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: туннель лёг, пока модуль не работал: событие не повторится. Мутация: ждать события → красный.
#[tokio::test]
async fn restart_with_down_tunnel_swaps_once() {
    let h = gw_module("fv-auto-restart", json!([down_tunnel(SWAP_ID, OLD)])).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    auto_end(&h, &mut events).await;
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!((scout_runs(&log).len(), put_bodies(&h).len()), (1, 1));

    // Перезапущен, пока итога ещё не было: история помнит, кто поставил сервер.
    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    verdict_is(&h, &mut events, "works").await;
    assert_eq!(put_bodies(&h).len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B67: переподключение к `/events` при живом обрыве нового поиска не начинает. Мутация: считать
// лежащий туннель провалом на каждой сверке → красный.
#[tokio::test]
async fn reconnect_does_not_double() {
    let h = auto_module("fv-auto-reconnect", |_| true).await;
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    let ran = scout_runs(&log).len();
    let mut reads = h.hits("GET", "/tunnels");
    h.fake.emit(CoreEvent::Connected { core_version: VERSION.to_owned(), instance_id: "again".to_owned() });
    // Сведение читает туннели один раз, исполнитель — тоже.
    settled(&h, &mut reads, 2).await;
    assert_eq!((scout_runs(&log).len(), searches(&mut events)), (ran, 0));
    assert_eq!(m.stop().await, exit::OK);
}

// B62, B67: остановка модуля прерывает и автоподмену — не дольше, чем помощнику дано на выход (3 с), хотя
// просьбу выйти он не слышит. Мутация: не отменять операцию / ждать помощника без срока → красный.
#[tokio::test]
async fn shutdown_during_auto_swap() {
    let h = auto_module("fv-auto-stop", |_| true).await;
    let pid = h.d.join("scout-pid");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ntrap '' TERM\ncat >/dev/null\necho $$ > '{0}.tmp'\nmv '{0}.tmp' '{0}'\nwhile :; do sleep 1; done\n",
        pid.display()
    ));
    let m = h.started().await;
    goes_down(&h, SWAP_ID);
    let pid = tokio::time::timeout(TEST_WAIT_TIMEOUT, async {
        loop {
            if let Ok(pid) = std::fs::read_to_string(&pid) {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("помощник не запущен");
    let code = tokio::time::timeout(Duration::from_secs(3 + 3), m.stop()).await.expect("остановка ждёт поиска");
    assert_eq!(code, exit::OK);
    assert!(!Path::new("/proc").join(pid.trim()).exists(), "процесс поиска жив");
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
}
