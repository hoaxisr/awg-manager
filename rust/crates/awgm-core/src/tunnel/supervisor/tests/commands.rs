//! Команды пользователя: намерение до события (Review Focus 5).

use super::*;

// Мутация: `wan_list` без модели (вся карта) или модель без `own`.
#[tokio::test(start_paused = true)]
async fn wan_list_excludes_own_tunnels() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 0, "disabled", None, |_| {}).await;
    x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
    // Обе записи для модели — выходы в интернет; первая — наша (`link`).
    for (id, sys) in [("OpkgTun0", "eth8"), ("Other0", "eth9")] {
        x.f.set_iface(id, json!({"type": "Unknown", "security-level": "public", "state": "up"}));
        std::fs::create_dir_all(x.w.sysfs.join(sys)).unwrap();
        x.w.ndms.ifaces().apply(layer(id, sys, "ipv4", "running"));
    }
    x.w.ndms.ifaces().mark_dirty();
    x.go();
    x.sync().await;
    let ids: Vec<String> = x.t().wan_list().await.into_iter().map(|w| w.id).collect();
    assert_eq!(ids, ["Other0", "PPPoE0"]);
}

// --- Команды пользователя: намерение до события (Review Focus 5) ---

// Мутация: событие задаче до `store.update` → задача видит прежнее `enabled: false`,
// старта нет, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_intent_written_before_any_command() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
    x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
    x.go();
    // Старт ядра позади: поводом старта будет только `Enable`.
    tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
    x.sync().await;
    x.reset();
    // Очередь хранилища занята медленной правкой: запись намерения встаёт за ней, и
    // событие, ушедшее раньше записи, застало бы задачу с прежним `enabled: false`.
    let store = x.w.store.clone();
    let slow = tokio::spawn(async move {
        store
            .update(|_| {
                std::thread::sleep(Duration::from_millis(100));
                Ok::<(), RecordError>(())
            })
            .await
    });
    tokio::task::yield_now().await;
    x.t().set_enabled(&id(A), true).await.unwrap();
    slow.await.unwrap().unwrap();
    until(|| !x.posts().is_empty()).await;
    let disk: Value = serde_json::from_slice(&std::fs::read(x.d.join("core.json")).unwrap()).unwrap();
    assert_eq!(disk["tunnels"][A]["enabled"], true);
    x.sync().await;
    assert_eq!(x.ups(), [true], "{:?}", x.posts());
}

// Мутация: сбой записи не останавливает событие → `up:true`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_store_failure_sends_nothing() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
    x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
    x.go();
    x.sync().await;
    x.reset();
    let before = x.w.store.get();
    std::fs::create_dir(x.d.join("core.json.part")).unwrap();
    let r = x.t().set_enabled(&id(A), true).await;
    assert!(matches!(r, Err(TunnelError::Store(_))), "{r:?}");
    tokio::time::sleep(Duration::from_secs(60)).await;
    x.sync().await;
    assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
    assert_eq!(*x.w.store.get(), *before);
}

#[tokio::test(start_paused = true)]
async fn tunnels_create_returns_before_convergence_and_native_record_made() {
    let mut x = sx().await;
    x.f.rule("\"import\"", Reply::Imported { created: "Wireguard2", intersects: "" });
    x.go();
    x.sync().await;
    let mut c = sample("new");
    c.backend = Backend::NativeWg;
    let id = x.t().create(c).await.unwrap();
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    let t = x.rec_of(&id.to_string()).unwrap();
    assert!(!t.enabled());
    until(|| x.posts().iter().any(|p| p.to_string().contains("\"import\""))).await;
    x.sync().await;
    assert!(!x.ups().contains(&true), "{:?}", x.posts());
    // Отказ `conf::check` — до записи: nativewg с I1–I5 сверх ядра пропускается, а
    // нечисловой keepalive — нет.
    let mut bad = sample("bad");
    bad.peer.persistent_keepalive = Some("x".into());
    assert!(matches!(x.t().create(bad).await, Err(TunnelError::Record(RecordError::Invalid(_)))));
    assert_eq!(x.w.store.get().tunnels.len(), 1);
}

/// NDMS ответил на импорт: запись `Wireguard2` с хуком создания.
async fn native_imported(x: &Sx) {
    until(|| x.posts().iter().any(|p| p.to_string().contains("\"import\""))).await;
    x.ndm(Hook { kind: HookKind::IfCreated, ..layer("Wireguard2", "nwg2", "", "") }).await;
}

async fn sx_native() -> Sx {
    let mut x = sx().await;
    x.f.rule("\"import\"", Reply::Imported { created: "Wireguard2", intersects: "" });
    x.f.rule("\"name\":\"Wireguard2\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg2"}}}"#));
    std::fs::create_dir_all(x.w.sysfs.join("nwg2")).unwrap();
    x.go();
    x.sync().await;
    x
}

// Мутация: слать `Created` и включённому → запись NDMS есть, `up` не ушёл, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r038_create_enabled_starts() {
    let x = sx_native().await;
    let c = TunnelCreate { enabled: true, backend: Backend::NativeWg, ..sample("new") };
    let id = x.t().create(c).await.unwrap().to_string();
    assert!(x.rec_of(&id).unwrap().enabled());
    native_imported(&x).await;
    until(|| x.ups().contains(&true)).await;
}

// Запустить нельзя (WAN нет) — создание не отменено: туннель включён, причина видна, с
// появлением WAN запускается.
#[tokio::test(start_paused = true)]
async fn tunnels_r038_create_enabled_without_wan_stays_with_reason() {
    let x = sx_native().await;
    x.wan(false).await;
    x.sync().await;
    let c = TunnelCreate { enabled: true, backend: Backend::NativeWg, ..sample("new") };
    let id = x.t().create(c).await.unwrap().to_string();
    x.sync().await;
    assert_eq!(x.state(&id).await, State::Error(Reason::WanDown));
    assert!(x.rec_of(&id).unwrap().enabled());
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    x.wan(true).await;
    native_imported(&x).await;
    until(|| x.ups().contains(&true)).await;
}

#[tokio::test(start_paused = true)]
async fn tunnels_r21_edit_mtu_without_private_key() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.go();
    x.sync().await;
    x.reset();
    let i = x.rec_of(A).unwrap().interface().clone();
    let e = InterfaceEdit { private_key: None, addresses: i.addresses, mtu: 1380, dns: i.dns, awg: i.awg };
    x.t().edit(&id(A), TunnelEdit { interface: Some(e), ..TunnelEdit::default() }).await.unwrap();
    x.sync().await;
    let t = x.rec_of(A).unwrap();
    assert_eq!((t.interface().private_key.as_str(), t.interface().mtu), (PRIV, 1380));
    let posts = x.posts();
    assert!(posts.iter().any(|p| p.to_string().contains("1380")), "{posts:?}");
    assert!(!posts.iter().any(|p| p.to_string().contains(PRIV)), "{posts:?}");
}

/// Хранилище занято медленной правкой: вызов встаёт за ней и отменяется, пока его
/// задание ждёт в очереди хранилища.
async fn cancel_while_store_busy<F: Future<Output: Send> + Send + 'static>(x: &Sx, call: F) {
    let store = x.w.store.clone();
    let slow = tokio::spawn(async move {
        store
            .update(|_| {
                std::thread::sleep(Duration::from_millis(100));
                Ok::<(), RecordError>(())
            })
            .await
    });
    tokio::task::yield_now().await;
    let h = tokio::spawn(call);
    // Вызов дошёл до очереди хранилища (своя задача у тела — раньше, чем отмена).
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    h.abort();
    slow.await.unwrap().unwrap();
}

// Ревью T16 I1. Мутация: тело `set_enabled` без `detached` → намерение записано,
// события нет, `up` не уходит, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_cancelled_set_enabled_still_sends_event() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
    x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
    x.go();
    tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
    x.sync().await;
    x.reset();
    let t = x.t().clone();
    cancel_while_store_busy(&x, async move { t.set_enabled(&id(A), true).await }).await;
    until(|| x.rec_of(A).is_some_and(|t| t.enabled())).await;
    until(|| !x.posts().is_empty()).await;
    x.sync().await;
    assert_eq!(x.ups(), [true], "{:?}", x.posts());
}

// Ревью T16 I1. Мутация: тело `edit` без `detached` → правка записана, задача её не
// применяет, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_cancelled_edit_still_applied() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.go();
    x.sync().await;
    x.reset();
    let i = x.rec_of(A).unwrap().interface().clone();
    let e = InterfaceEdit { private_key: None, addresses: i.addresses, mtu: 1380, dns: i.dns, awg: i.awg };
    let t = x.t().clone();
    cancel_while_store_busy(&x, async move { t.edit(&id(A), TunnelEdit { interface: Some(e), ..TunnelEdit::default() }).await })
        .await;
    until(|| x.rec_of(A).is_some_and(|t| t.interface().mtu == 1380)).await;
    until(|| x.posts().iter().any(|p| p.to_string().contains("1380"))).await;
}
