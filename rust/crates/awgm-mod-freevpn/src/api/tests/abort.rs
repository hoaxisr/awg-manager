//! Обрыв запроса клиентом не прерывает операцию.

use super::*;

// Отмена вызывающей HTTP-задачи не прерывает `spawn_op`, а `op_guard` удерживает
// канал дренажа до завершения записи на диск (без `sleep`).
#[tokio::test]
async fn spawn_op_survives_caller_abort_and_drains_op_guard() {
    let (_dir, _fake, st) = test_state("fv-api-spawn").await;
    let (ops_tx, mut ops_rx) = mpsc::channel::<()>(1);
    st.set_op_tx(Some(ops_tx));

    let (entered_tx, entered_rx) = oneshot::channel::<()>();
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let st_call = st.clone();
    let caller = tokio::spawn(async move {
        let _ = spawn_op(st_call, move |st_in| async move {
            let _ = entered_tx.send(());
            let _ = release_rx.await;
            st_in
                .update(|d| {
                    d.config.scan_interface = "wg0".to_owned();
                    Ok(())
                })
                .await
        })
        .await;
    });

    tokio::time::timeout(Duration::from_secs(5), entered_rx)
        .await
        .expect("таймаут входа в spawn_op")
        .unwrap();

    // Детерминированно отменяем ожидающий HTTP-обработчик.
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());

    // Сбрасываем ссылку на отправитель в `St`: канал должен остаться открытым,
    // пока отцепленная задача удерживает свой `op_guard`.
    st.set_op_tx(None);
    assert!(
        matches!(ops_rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
        "канал дренажа не должен закрываться до завершения отцепленной операции"
    );

    release_tx.send(()).unwrap();
    let drained = tokio::time::timeout(Duration::from_secs(5), ops_rx.recv())
        .await
        .expect("таймаут дренажа spawn_op");
    assert!(drained.is_none(), "после завершения задачи канал обязан закрыться");
    assert_eq!(
        st.data().config.scan_interface,
        "wg0",
        "отцепленная операция обязана довести запись в хранилище до конца"
    );
}

// Детерминированная проверка реальных обработчиков `account_register` (пустой слот и PATCH
// ротации) и `apply_post` (`create`, `reuseAccount=false`): явный `caller.abort()` отменяет
// HTTP-обработчик ДО освобождения ответа Cloudflare, но `spawn_op` доводит запись до конца
// и удерживает `op_guard` до завершения.
#[tokio::test]
async fn real_handlers_survive_caller_abort_and_drain_op_guard() {
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
    let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let reg_n = AtomicUsize::new(0);

    let uf = UnitFetch::new("fv-api-abort-fetch", move |req| {
        let method = req["method"].as_str().unwrap_or("").to_owned();
        let _ = entered_tx.send(method.clone());
        let _ = release_rx.lock().unwrap().recv();
        if method == "PATCH" {
            (204, String::new())
        } else {
            let n = reg_n.fetch_add(1, Ordering::Relaxed) + 1;
            (200, unit_reg_ok(&format!("abort-{n}"), &format!("tok-ab-{n}")))
        }
    });
    let release_tx = release_tx_init;

    let (_dir, fake, st) = test_state_with_fetch("fv-api-abort-st", uf.client.clone()).await;
    fake.rule("GET", "/tunnels", 200, json!([]));
    fake.rule("POST", "/tunnels", 201, json!({"id": "t-abrt22"}));
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<String>();
    fake.on("POST", "/events", move |rec| {
        if let Some(reason) = rec.body["reason"].as_str().filter(|_| rec.body["resource"] == "freevpn.state") {
            let _ = ev_tx.send(reason.to_owned());
        }
    });
    let (ops_tx, mut ops_rx) = mpsc::channel::<()>(1);
    st.set_op_tx(Some(ops_tx));

    // 1. account_register на пустом слоте: отменяем обработчик во время POST /reg.
    let st1 = st.clone();
    let caller1 = tokio::spawn(async move {
        let _ = account_register(State(st1), Ok(Bytes::from("{}"))).await;
    });
    let m1 = tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
        .await
        .expect("таймаут POST /reg")
        .unwrap();
    assert_eq!(m1, "POST");
    caller1.abort();
    assert!(caller1.await.unwrap_err().is_cancelled());
    release_tx.send(()).unwrap();
    let ev1 = tokio::time::timeout(Duration::from_secs(5), ev_rx.recv())
        .await
        .expect("таймаут события account_registered")
        .unwrap();
    assert_eq!(ev1, "account_registered");
    let after1 = st.data().account.expect("аккаунт обязан сохраниться");
    assert_eq!(after1.id, "abort-1");
    let old_pub = after1.public_key.clone();

    // 2. account_register {force:true}: отменяем обработчик во время PATCH /reg/abort-1.
    let st2 = st.clone();
    let caller2 = tokio::spawn(async move {
        let _ = account_register(State(st2), Ok(Bytes::from(r#"{"force":true}"#))).await;
    });
    let m2 = tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
        .await
        .expect("таймаут PATCH /reg/abort-1")
        .unwrap();
    assert_eq!(m2, "PATCH");
    let mid2 = st.data();
    assert_eq!(mid2.account.as_ref().unwrap().public_key, old_pub);
    let pending_pub = mid2
        .pending_key
        .as_ref()
        .expect("pendingKey обязан быть записан до PATCH")
        .public_key
        .clone();
    assert_ne!(pending_pub, old_pub);
    assert!(super::state_get(State(st.clone())).await.ok().unwrap().0.key_change_unconfirmed);
    caller2.abort();
    assert!(caller2.await.unwrap_err().is_cancelled());
    release_tx.send(()).unwrap();
    let ev2 = tokio::time::timeout(Duration::from_secs(5), ev_rx.recv())
        .await
        .expect("таймаут события ротации")
        .unwrap();
    assert_eq!(ev2, "account_registered");
    let after2 = st.data();
    assert_eq!(after2.account.unwrap().public_key, pending_pub);
    assert!(after2.pending_key.is_none());
    assert!(!super::state_get(State(st.clone())).await.ok().unwrap().0.key_change_unconfirmed);

    // 3. apply_post (create, reuseAccount=false): отменяем обработчик, закрываем op_tx
    //    и проверяем, что канал дренажа остаётся открытым до завершения отцепленной операции.
    let st3 = st.clone();
    let body3 = json!({
        "action": "create",
        "endpoint": "162.159.192.1:2408",
        "mode": "kernel",
        "reuseAccount": false
    })
    .to_string();
    let caller3 = tokio::spawn(async move {
        let _ = apply_post(State(st3), Ok(Bytes::from(body3))).await;
    });
    let m3 = tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
        .await
        .expect("таймаут POST /reg в apply create")
        .unwrap();
    assert_eq!(m3, "POST");
    caller3.abort();
    assert!(caller3.await.unwrap_err().is_cancelled());
    st.set_op_tx(None);
    assert!(
        matches!(ops_rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
        "op_guard обязан удерживать канал дренажа до завершения отцепленного apply_post"
    );
    release_tx.send(()).unwrap();
    let drained = tokio::time::timeout(Duration::from_secs(5), ops_rx.recv())
        .await
        .expect("таймаут дренажа apply_post");
    assert!(drained.is_none(), "после завершения apply_post канал обязан закрыться");
    let after3 = st.data();
    assert_eq!(after3.owned, ["t-abrt22"]);
    assert_eq!(after3.tunnel_accounts.len(), 1);
    assert_eq!(after3.tunnel_accounts[0].account.id, "abort-2");
    assert_eq!(uf.calls().len(), 3);
}
