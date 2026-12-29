//! Автозамена: человек вмешался, пока туннелю получают новый ключ (B67, B68).

use super::*;

/// Туннель лёг, регистрация запрошена и не отвечает; `act` вмешивается, потом ответ приходит. Отвечает, чьи
/// регистрации где остались; записи с новым ключом не было.
async fn during_registration(
    name: &str,
    act: impl AsyncFnOnce(&H, &mut mpsc::UnboundedReceiver<Recorded>),
) -> Fates {
    let mut h = deaf_module(name).await;
    let (entered_tx, mut entered) = mpsc::unbounded_channel::<()>();
    let (retire_tx, mut retire) = mpsc::unbounded_channel::<()>();
    let (release, held) = held_channel();
    let _fetch = FetchServer::install(&mut h, move |req| {
        if req["method"] != "POST" {
            let _ = retire_tx.send(());
            return (500, String::new());
        }
        let _ = entered_tx.send(());
        let _ = held.lock().unwrap().recv();
        (200, reg_ok_json(NEW, "tok-new"))
    });
    install_scout_lines(&h, &three_hits());
    let (m, mut events) = started_down(&h).await;
    recv_timeout(&mut entered, "POST /reg").await;
    act(&h, &mut events).await;
    release.send(()).unwrap();
    // Регистрация не пригодилась. Снимать её модуль берётся сам, без новых событий; не удалось — она ждёт
    // следующей попытки.
    recv_timeout(&mut retire, "DELETE /reg").await;
    nudged(&h, &mut events, "регистрация на снятии", || fates(&h)[3].contains(&NEW.to_owned())).await;
    assert_eq!(key_puts(&h), Vec::<usize>::new(), "{name}");
    assert_eq!(m.stop().await, exit::OK);
    fates(&h)
}

// B67, B68: пока Cloudflare отвечает, автоподмену выключили, туннель выключили, удалили, сменили ему сервер
// или ключ. Туннель не тронут, новая регистрация — на снятии; у удалённого — обе. Мутация: не сверять ключ /
// сервер / желание автоподмены перед записью, бросить черновик → красный.
#[tokio::test]
async fn user_acts_while_the_key_is_registered() {
    let kept = ids(&[OLD_KEY], &[], &[], &[NEW]);
    let switched = during_registration("fv-rekey-user-off", async |h, _| {
        assert_eq!(switch(h, SWAP_ID, false).await.0, 200);
    });
    assert_eq!(switched.await, kept);
    let disabled = during_registration("fv-rekey-user-dis", async |h, _| {
        core_set(h, SWAP_ID, |t| t["enabled"] = json!(false));
    });
    assert_eq!(disabled.await, kept);
    let server = during_registration("fv-rekey-user-srv", async |h, _| user_server(h, "down"));
    assert_eq!(server.await, kept);
    let key = during_registration("fv-rekey-user-key", async |h, _| {
        core_set(h, SWAP_ID, |t| t["publicKey"] = json!("ключ человека"));
    });
    assert_eq!(key.await, kept);
    let deleted = during_registration("fv-rekey-user-del", async |h, events| {
        h.tunnels.lock().unwrap().as_array_mut().unwrap().clear();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.tunnel_deleted(SWAP_ID);
        wait_event_reason(events, "tunnel_deleted").await;
    });
    assert_eq!(deleted.await, ids(&[], &[], &[], &[OLD_KEY, NEW]));
}

// B67, B68: запись с новым ключом уже у ядра. Автоподмену выключили — запись доходит целиком: и сервер, и ключ,
// и учёт; туннель удалили — на снятии обе регистрации. Мутация: бросить учёт отменённой операции → красный.
#[tokio::test]
async fn user_acts_while_the_core_writes_the_key() {
    for deleted in [false, true] {
        let mut h = deaf_module(&format!("fv-rekey-write-{deleted}")).await;
        let _fetch = registrar(&mut h);
        let mut core = SilentCore::install(&mut h);
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        core.hold("PUT /tunnels");
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        for n in 0..4 {
            recv_timeout(&mut core.held, "PUT").await;
            if n < 3 {
                core.release.notify_one();
            }
        }
        assert_eq!(fates(&h), ids(&[OLD_KEY], &[NEW], &[], &[]));
        if deleted {
            h.tunnels.lock().unwrap().as_array_mut().unwrap().clear();
            h.fake.rule("GET", "/tunnels", 200, json!([]));
            h.fake.rule("PUT", "/tunnels/", 404, json!({"code": "not_found", "message": "нет"}));
            h.tunnel_deleted(SWAP_ID);
            wait_event_reason(&mut events, "tunnel_deleted").await;
        } else {
            assert_eq!(switch(&h, SWAP_ID, false).await.0, 200);
        }
        core.release.notify_one();
        let want = if deleted { ids(&[], &[], &[], &[OLD_KEY, NEW]) } else { ids(&[NEW], &[], &[], &[OLD_KEY]) };
        nudged(&h, &mut events, "регистрации сведены", || fates(&h) == want).await;
        if !deleted {
            assert_eq!(h.tunnels.lock().unwrap()[0]["peer"]["endpoint"], THREE[0]);
            assert_eq!(swap_items(&h)[0]["newKey"], true);
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}
