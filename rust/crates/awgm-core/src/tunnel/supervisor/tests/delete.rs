//! Удаление туннеля (B25, Р24, B11).

use super::*;
use crate::tunnel::probe::FakeProbe;
use awgm_proto::check::CheckEdit;

// --- Удаление (B25, Р24, B11) ---

// Снос до удаления записи.
#[tokio::test(start_paused = true)]
async fn tunnels_b25_delete_order() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.go();
    x.sync().await;
    x.t().delete(&id(A)).await.unwrap();
    assert!(x.posts().iter().any(|p| p == &json!({"interface": {"Wireguard2": {"no": true}}})), "{:?}", x.posts());
    assert!(x.rec_of(A).is_none());
}

#[tokio::test(start_paused = true)]
async fn tunnels_b25_delete_failure_keeps_record() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.f.rule("\"no\":true", Reply::Status("interface is busy"));
    x.go();
    x.sync().await;
    let r = x.t().delete(&id(A)).await;
    assert!(matches!(r, Err(TunnelError::Failed(Reason::Rejected(_)))), "{r:?}");
    assert!(x.rec_of(A).is_some());
}

// Мутация: отказ `Foreign` как прочий → запись остаётся, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r24_delete_of_renamed_record_forgets_without_ndms() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("tun"), |_| {}).await;
    x.iface("OpkgTun3", "Home VPN", "running");
    x.owned(A, |d, id| {
        let r = EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "ppp0".into(), wan: Some("PPPoE0".into()), guard: false, parent: None };
        record::set_endpoint_route(d, id, Some(r))?;
        record::set_dns(d, id, vec!["192.0.2.53".parse().unwrap()])
    })
    .await;
    x.go();
    tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(matches!(x.state(A).await, State::Error(Reason::Foreign(_))), "{:?}", x.state(A).await);
    x.reset();
    crate::log::take_lines();
    x.t().delete(&id(A)).await.unwrap();
    assert_eq!(x.posts(), Vec::<Value>::new());
    let lines = x.lines();
    assert!(has(&lines, "route del 192.0.2.1/32 dev ppp0"), "{lines:?}");
    assert!(x.rec_of(A).is_none());
    let w = logged("W ", "оставлена пользователю");
    assert_eq!(w.len(), 1);
    // Ревью M2: свои серверы имён на чужой записи не снимаются — их список пользователю.
    assert!(w[0].contains("192.0.2.53"), "{w:?}");
}

// Удержание уходит вместе с записью туннеля, а разрешение осталось снятым: политики названы в той же строке. Мутация: без
// `holds` в `leave` → красный.
#[tokio::test(start_paused = true)]
async fn delete_of_foreign_record_names_held_policies() {
    for be in [Backend::Kernel, Backend::NativeWg] {
        let mut x = sx().await;
        x.w.probe = Arc::new(FakeProbe::default());
        let hold = CheckEdit { hold: Some(true), ..CheckEdit::default() };
        x.add(A, be, 3, "running", Some("tun"), |c| c.check = Some(hold)).await;
        x.iface(&names(be, 3).0, "Home VPN", "running");
        x.owned(A, |d, id| {
            let held = [("Policy0", "Гости"), ("Policy5", "Policy5")];
            record::set_holds(d, id, held.map(|(p, n)| record::PolicyHold { policy: p.into(), name: n.into(), order: 0 }).into())
        })
        .await;
        x.go();
        x.sync().await;
        crate::log::take_lines();
        x.t().delete(&id(A)).await.unwrap();
        let w = logged("W ", "оставлена пользователю");
        assert!(w.len() == 1 && w[0].contains("«Гости», «Policy5» не возвращено"), "{be:?} {w:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn tunnels_storage_b11_delete_parent_refused_before_commands() {
    let mut x = sx().await;
    x.add(B, Backend::Kernel, 4, "disabled", None, |_| {}).await;
    x.add(A, Backend::Kernel, 3, "disabled", None, |c| c.wan = WanRef::Tunnel(id(B))).await;
    x.go();
    x.sync().await;
    x.reset();
    let r = x.t().delete(&id(B)).await;
    assert!(matches!(r, Err(TunnelError::Record(RecordError::HasChildren { .. }))), "{r:?}");
    x.sync().await;
    assert_eq!(x.sent(), (0, 0));
    assert!(x.rec_of(B).is_some());
}

// Ревизия П5 (п.4): своя запись снесена, `link` ещё не снят (B21 впереди), и та же id
// создана снова — это уже чужая (пользователь создал свою), модели WAN нужен список.
// Мутация: без учёта сноса → `link` признаёт её своей, списка нет, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_p5_recreated_id_after_own_destroy_is_foreign() {
    let x = sx_idle().await;
    let gets = x.f.gets("/rci/show/interface");
    let h = |kind| Hook { kind, ..layer("Wireguard2", "nwg2", "", "") };
    x.hook(h(HookKind::IfDestroyed)).await;
    x.hook(h(HookKind::IfCreated)).await;
    x.sync().await;
    // Один — свежая проверка B21 в задаче, второй — список супервизора.
    assert_eq!(x.f.gets("/rci/show/interface") - gets, 2, "{:?}", x.f.requests());
}

// Отмена вызова `delete` посреди сноса не рвёт удаление: запись забыта, `deleting`
// пуст. Мутация: тело без своей задачи → запись остаётся, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_cancelled_delete_still_forgets() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.f.rule("\"no\":true", Reply::Delay(Duration::from_secs(1), Box::new(Reply::Ok)));
    x.go();
    x.sync().await;
    let cut = tokio::time::timeout(Duration::from_millis(100), x.t().delete(&id(A))).await;
    assert!(cut.is_err(), "вызов не отменён");
    assert!(x.posts().iter().any(|p| p.to_string().contains("\"no\":true")), "{:?}", x.posts());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(x.rec_of(A).is_none());
    assert!(lock(&x.t().x.deleting).is_empty());
    assert_eq!(x.t().delete(&id(A)).await, Err(TunnelError::Record(RecordError::NotFound(id(A)))));
}

// `Stop` в пачке — список не спрашивается. Мутация: снимок и с `Stop` → GET, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_stop_in_batch_skips_list() {
    let mut x = sx().await;
    x.go();
    x.sync().await;
    x.f.list_delay(Duration::from_secs(30));
    x.w.ndms.ifaces().mark_dirty();
    x.f.clear();
    let t = x.t.take().unwrap();
    t.x.msgs.send(Msg::Hook(layer("Bridge0", "br0", "link", "running"))).unwrap();
    t.shutdown().await;
    assert_eq!(x.f.gets("/rci/show/interface"), 0, "{:?}", x.f.requests());
}

// Ревью M6: второе удаление того же id, пока идёт первое, — `NotFound`. Мутация: без
// учёта удалений в полёте → `Closed`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_m6_second_concurrent_delete_not_found() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.f.rule("\"no\":true", Reply::Delay(Duration::from_secs(1), Box::new(Reply::Ok)));
    x.go();
    x.sync().await;
    let t = x.t().clone();
    let first = tokio::spawn(async move { t.delete(&id(A)).await });
    until(|| x.posts().iter().any(|p| p.to_string().contains("\"no\":true"))).await;
    assert_eq!(x.t().delete(&id(A)).await, Err(TunnelError::Record(RecordError::NotFound(id(A)))));
    first.await.unwrap().unwrap();
    assert!(x.rec_of(A).is_none());
}
