//! Автозамена: судьба прежней и новой регистрации туннеля (B68).

use super::*;

// B68: Cloudflare регистрацию не дал — ключ, адрес и учёт туннеля прежние, а следующая попытка — только с
// поиском: между редкими поисками модуль к Cloudflare не ходит. Дал — новый ключ уходит уже первой записью.
// Мутация: не считать отказ пустым поиском / писать туннель без ключа → красный.
#[tokio::test]
async fn refused_registration_waits_for_the_next_search() {
    let mut h = deaf_module("fv-rekey-429").await;
    let open = Arc::new(AtomicBool::new(false));
    let open_in = open.clone();
    let fetch = FetchServer::install(&mut h, move |req| match req["method"].as_str() {
        Some("POST") if open_in.load(Ordering::SeqCst) => (200, reg_ok_json(NEW, "tok-new")),
        Some("POST") => (429, String::new()),
        _ => (500, String::new()),
    });
    let log = install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    logged("");
    // Обрыв: поиск на первой и второй серии, дальше — на каждой шестой.
    let mut per_search = 0;
    for n in 1..=8 {
        core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
        let (tried, puts) = (reg_calls(&fetch), put_bodies(&h).len());
        let mut reads = h.hits("GET", "/tunnels");
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        if ![1, 2, 8].contains(&n) {
            settled(&h, &mut reads, 1).await;
            assert_eq!(reg_calls(&fetch), tried, "серия {n}");
            continue;
        }
        let row = auto_end(&h, &mut events).await;
        assert_eq!(
            (&row["lastAttempt"]["result"], &row["lastAttempt"]["errorCode"]),
            (&json!("failed"), &json!("freevpn.key_not_renewed")),
            "{row}"
        );
        assert_eq!(row["nextIn"], if n == 1 { 1 } else { 6 }, "считается, как пустой поиск");
        assert_eq!(logged("завершилась ошибкой"), usize::from(n == 1), "одна строка на обрыв");
        per_search = if n == 1 { reg_calls(&fetch) } else { per_search };
        assert_eq!(reg_calls(&fetch) - tried, per_search, "серия {n}");
        assert_eq!(put_bodies(&h).len() - puts, if n == 1 { 3 } else { 0 });
        assert_eq!(fates(&h), ids(&[OLD_KEY], &[], &[], &[]));
    }
    assert_eq!(scout_runs(&log).len(), 3);
    open.store(true, Ordering::SeqCst);
    for n in 1..=6 {
        let mut reads = h.hits("GET", "/tunnels");
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        if n < 6 {
            settled(&h, &mut reads, 1).await;
        }
    }
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_eq!(key_puts(&h), [3]);
    assert_eq!(fates(&h), ids(&[NEW], &[], &[], &[OLD_KEY]));
    assert_eq!(m.stop().await, exit::OK);
}

/// Как ядро отвечает на запись с новым ключом.
#[derive(Clone, Copy, PartialEq)]
enum Answer {
    Refuses,
    /// 502, а запись не принята.
    LostOld,
    /// 502, а запись принята.
    LostNew,
}

/// `answer` — на запись с новым ключом; `silent` — и туннелей ядро после неё не отдаёт.
fn answer_key_put(h: &H, answer: Answer, silent: bool) {
    let (fake, mode) = (h.fake.clone(), h.core_mode.clone());
    let puts = AtomicUsize::new(0);
    let sorry = json!({"code": "internal", "message": "сбой"});
    h.fake.on("PUT", "/tunnels/", move |r| {
        // Обвязка ядра разбирает запрос раньше: отказ ей нужен до записи с ключом.
        if puts.fetch_add(1, Ordering::SeqCst) == 2 && answer != Answer::LostNew {
            *mode.lock().unwrap() = CoreMode::Refuses;
        }
        if r.body["interface"]["privateKey"].is_string() {
            fake.rule("PUT", "/tunnels/", if answer == Answer::Refuses { 400 } else { 502 }, sorry.clone());
            if silent {
                fake.rule("GET", "/tunnels", 500, sorry.clone());
            }
        }
    });
}

// B41, B68: ядро отвергло запись либо ответило сбоем — тогда решает `publicKey` туннеля: чей он, та
// регистрация остаётся ему, другая идёт на снятие. Мутация: решать по адресу сервера / снять обе / снять
// прежнюю до ответа → красный.
#[tokio::test]
async fn key_put_outcome_decides_both_registrations() {
    for (n, answer) in [Answer::Refuses, Answer::LostOld, Answer::LostNew].into_iter().enumerate() {
        let mut h = deaf_module(&format!("fv-rekey-put-{n}")).await;
        let _fetch = registrar(&mut h);
        answer_key_put(&h, answer, false);
        install_scout_lines(&h, &three_hits());
        let (m, mut events) = started_down(&h).await;
        let row = auto_end(&h, &mut events).await;
        let renewed = answer == Answer::LostNew;
        let (own, retired) = if renewed { (NEW, OLD_KEY) } else { (OLD_KEY, NEW) };
        assert_eq!(fates(&h), ids(&[own], &[], &[], &[retired]), "{n}");
        assert_eq!(row.get("lastAttempt").is_none(), renewed, "{row}");
        assert_eq!(swap_items(&h)[0]["newEndpoint"], THREE[if renewed { 0 } else { 2 }]);
        assert_eq!(swap_items(&h)[0].get("newKey").is_some(), renewed);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B41, B68: новый ключ ушёл с тем же сервером, ответ потерян: по адресу исход не виден, а по ключу — виден.
// Мутация: решать по адресу сервера → красный.
#[tokio::test]
async fn lost_answer_with_the_same_server_is_settled_by_the_key() {
    let mut h = deaf_module("fv-rekey-same").await;
    let _fetch = registrar(&mut h);
    answer_key_put(&h, Answer::LostNew, false);
    let two = three_hits()[..2].to_vec();
    install_scout_runs(&h, &[two.clone(), two, three_hits()[2..].to_vec()]);
    let (m, mut events) = started_down(&h).await;
    auto_end(&h, &mut events).await;
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    search_after_sparse(&h, &mut events).await;
    assert_eq!(written_endpoints(&h)[4..], pairs("PUT", &[THREE[2], THREE[2]]));
    assert_eq!((key_puts(&h), fates(&h)), (vec![5], ids(&[NEW], &[], &[], &[OLD_KEY])));
    assert_eq!(swap_items(&h).last().unwrap()["newKey"], true);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: ядро не сказало ни об исходе, ни о туннеле — обе регистрации целы и ничего не снимается, пока туннели
// не прочтутся. Мутация: снять любую из двух сразу / не сводить при чтении → красный.
#[tokio::test]
async fn unknown_key_put_keeps_both_registrations() {
    for answer in [Answer::LostOld, Answer::LostNew] {
        let renewed = answer == Answer::LostNew;
        let mut h = deaf_module(&format!("fv-rekey-silent-{renewed}")).await;
        let fetch = registrar(&mut h);
        answer_key_put(&h, answer, true);
        install_scout_lines(&h, &three_hits());
        let (m, mut events) = started_down(&h).await;
        wait_event_reason(&mut events, "get_warp_finished").await;
        assert_eq!(fates(&h), ids(&[OLD_KEY], &[NEW], &[], &[]));
        changed(&h, SWAP_ID);
        wait_event_reason(&mut events, "tunnel_changed").await;
        assert_eq!(fates(&h), ids(&[OLD_KEY], &[NEW], &[], &[]), "туннели не прочитаны");
        assert!(!fetch.calls().iter().any(|c| c["method"] == "DELETE"));

        core_set(&h, SWAP_ID, |_| ());
        changed(&h, SWAP_ID);
        wait_event_reason(&mut events, "tunnel_changed").await;
        let (own, retired) = if renewed { (NEW, OLD_KEY) } else { (OLD_KEY, NEW) };
        assert_eq!(fates(&h), ids(&[own], &[], &[], &[retired]), "{renewed}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B16, B62, B68: модуль остановлен после `POST /reg`, до записи туннеля: регистрация с этой минуты на диске, а
// на старте она уходит на снятие; туннель при своей. Мутация: регистрировать без черновика → красный.
#[tokio::test]
async fn stop_after_registration_loses_nothing() {
    let mut h = deaf_module("fv-rekey-stop").await;
    edit_disk(&h, |d| {
        let old = &mut d["tunnelAccounts"][0]["account"];
        (old["license"], old["warpPlus"]) = (json!("LIC-TUN"), json!(true));
    });
    let (entered_tx, mut entered) = mpsc::unbounded_channel::<()>();
    let (release, held) = held_channel();
    let first = FetchServer::install(&mut h, move |req| {
        if req["method"] == "PUT" {
            let _ = entered_tx.send(());
            let _ = held.lock().unwrap().recv();
        }
        (200, reg_ok_json(NEW, "tok-new"))
    });
    install_scout_lines(&h, &three_hits());
    let (m, _events) = started_down(&h).await;
    recv_timeout(&mut entered, "перенос лицензии").await;
    // Пропади питание сейчас, запись уже на диске.
    assert_eq!(fates(&h), ids(&[OLD_KEY], &[], &[NEW], &[]));
    assert_eq!(m.stop().await, exit::OK);
    drop(release);
    drop(first);
    let [own, rekey, draft, retire] = fates(&h);
    assert_eq!((own, rekey, [draft, retire].concat()), (vec![OLD_KEY.to_owned()], vec![], vec![NEW.to_owned()]));

    let _fetch = registrar(&mut h);
    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    let m = h.started().await;
    assert_eq!(fates(&h), ids(&[OLD_KEY], &[], &[], &[NEW]));
    assert_eq!(key_puts(&h), Vec::<usize>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B62, B68: питание пропало, когда запись с новым ключом была в пути. На старте решает ядро: туннель с новым
// ключом, с прежним, без ключа (решать рано) либо его уже нет. Мутация: не сводить на старте / считать
// неизвестный ключ прежним → красный.
#[tokio::test]
async fn restart_settles_the_key_by_the_core() {
    let new = sample_acct(NEW, "tok-new", [84u8; 32]);
    let cases = [
        (Some(new.public_key.clone()), ids(&[NEW], &[], &[], &[OLD_KEY])),
        (Some(old_account().public_key.clone()), ids(&[OLD_KEY], &[], &[], &[NEW])),
        (None, ids(&[OLD_KEY], &[NEW], &[], &[])),
    ];
    for (n, (key, want)) in cases.into_iter().enumerate() {
        let mut h = deaf_module(&format!("fv-rekey-boot-{n}")).await;
        let _fetch = registrar(&mut h);
        edit_disk(&h, |d| d["pendingRekeys"] = json!({SWAP_ID: new}));
        core_set(&h, SWAP_ID, |t| match key {
            Some(key) => t["publicKey"] = json!(key),
            None => drop(t.as_object_mut().unwrap().remove("publicKey")),
        });
        let m = h.started().await;
        assert_eq!(fates(&h), want, "{n}");
        assert!(!h.get("/api/m/freevpn/state").await.1.to_string().contains("pendingRekeys"));
        assert_eq!(m.stop().await, exit::OK);
    }
    let mut h = deaf_module("fv-rekey-boot-gone").await;
    let _fetch = registrar(&mut h);
    edit_disk(&h, |d| d["pendingRekeys"] = json!({SWAP_ID: new}));
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;
    assert_eq!(fates(&h), ids(&[], &[], &[], &[OLD_KEY, NEW]));
    assert_eq!(m.stop().await, exit::OK);
}

// B63, B68: прежним ключом пользуется и другой туннель — его регистрация остаётся в `pendingRetire`, `DELETE`
// нет. Мутация: снимать сразу, мимо общих правил → красный.
#[tokio::test]
async fn shared_old_key_is_not_retired() {
    let mut h = deaf_module("fv-rekey-shared").await;
    let mut other = own_warp_tunnel("162.159.192.7:2408");
    (other["id"], other["publicKey"]) = (json!("t-samkey"), json!(old_account().public_key));
    h.tunnels.lock().unwrap().as_array_mut().unwrap().push(other);
    core_set(&h, SWAP_ID, |_| ());
    let fetch = registrar(&mut h);
    install_scout_lines(&h, &three_hits());
    let (m, mut events) = started_down(&h).await;
    assert_swapped(&auto_end(&h, &mut events).await);
    nudged(&h, &mut events, "очередь снятия пройдена", || logged("пользуются туннели") > 0).await;
    assert_eq!(fates(&h), ids(&[NEW], &[], &[], &[OLD_KEY]));
    assert!(!fetch.calls().iter().any(|c| c["method"] == "DELETE"), "{:?}", fetch.calls().len());
    assert_eq!(m.stop().await, exit::OK);
}

// B68: туннель работал ключом основного слота, искали выделенным. Новая регистрация встаёт и в слот: негодным
// ключом ни искать, ни подключать нельзя. WARP+ слота не перенёсся — слот прежний, иначе ключ лицензии пропал
// бы. Мутация: не менять слот / менять и без лицензии → красный.
#[tokio::test]
async fn primary_slot_follows_the_tunnel() {
    let cases = [("", NEW, ids(&[NEW], &[], &[], &[OLD_KEY])), ("LIC-SLOT", OLD_KEY, ids(&[NEW], &[], &[], &[]))];
    for (license, slot, want) in cases {
        let mut h = deaf_module(&format!("fv-rekey-slot-{slot}")).await;
        edit_disk(&h, |d| {
            let mut old = d["tunnelAccounts"][0]["account"].clone();
            (old["license"], old["warpPlus"]) = (json!(license), json!(!license.is_empty()));
            d["tunnelAccounts"][0]["account"] = old.clone();
            d["scanAccount"] = json!(sample_acct("scan-slot", "tok-scan", [85u8; 32]));
            d["account"] = old;
        });
        let _fetch = registrar(&mut h);
        install_scout_lines(&h, &three_hits());
        let (m, mut events) = started_down(&h).await;
        assert_swapped(&auto_end(&h, &mut events).await);
        assert_eq!((h.disk::<ModuleData>().account.unwrap().id.as_str(), fates(&h)), (slot, want));
        assert_eq!(m.stop().await, exit::OK);
    }
}
