//! Проверка туннеля (pingcheck B2–B4).

use super::*;
use super::events::next;
use super::events::drained;

// --- Проверка туннеля (pingcheck B2–B4) ---

use crate::tunnel::probe::FakeProbe;
use awgm_proto::check::{CheckEdit, CheckState};

/// Поднятый туннель `A`, его проба висит.
async fn sx_probed() -> (Sx, Arc<FakeProbe>) {
    sx_probed_on(Backend::NativeWg, None).await
}

async fn sx_probed_on(be: Backend, dev: Option<&str>) -> (Sx, Arc<FakeProbe>) {
    let mut x = sx().await;
    x.add(A, be, 2, "running", dev, |_| {}).await;
    let p = Arc::new(FakeProbe::default());
    x.w.probe = p.clone();
    x.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
    x.go();
    x.sync().await;
    until(|| p.live() == 1).await;
    (x, p)
}

// B2. Мутация: `Prober` без `Drop` → проба живёт после остановки, красный.
#[tokio::test(start_paused = true)]
async fn stop_during_probe_does_not_wait() {
    let (mut x, p) = sx_probed().await;
    let t0 = Instant::now();
    x.t.take().unwrap().shutdown().await;
    assert!(t0.elapsed() < Duration::from_secs(7), "{:?}", t0.elapsed());
    until(|| p.live() == 0).await;
}

// Мутация: без `checks.forget` → красный.
#[tokio::test(start_paused = true)]
async fn deleted_tunnel_forgotten() {
    let (x, p) = sx_probed().await;
    // Опущенный даёт запись журнала.
    p.answer(Duration::ZERO, None);
    x.t().edit(&id(A), TunnelEdit { check: Some(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() }), ..TunnelEdit::default() }).await.unwrap();
    until(|| !x.w.checks.log(None, 0, usize::MAX).0.is_empty()).await;
    assert!(x.w.checks.view(&id(A)).is_some());
    x.t().delete(&id(A)).await.unwrap();
    assert_eq!((x.w.checks.view(&id(A)), x.w.checks.log(None, 0, usize::MAX).0), (None, vec![]));
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!((p.count(), x.w.checks.view(&id(A))), (2, None));
}

// Состояние в ответе — о записи в нём: правку задача разбирает позже ответа на неё. Мутация: книга без
// сверки записи → прежний период либо причина прежнего сервера, красный.
#[tokio::test(start_paused = true)]
async fn view_check_is_of_the_record() {
    for endpoint in [false, true] {
        let (x, p) = sx_probed().await;
        p.answer(Duration::ZERO, Some(awgm_proto::check::CheckCause::NoLink));
        // Висящая проба — по прежнему ответу; новая — с правкой периода.
        let period = |n| TunnelEdit { check: Some(CheckEdit { interval_sec: Some(n), ..CheckEdit::default() }), ..TunnelEdit::default() };
        x.t().edit(&id(A), period(50)).await.unwrap();
        until(|| x.w.checks.log(None, 0, usize::MAX).0.len() == 1).await;
        let v = x.t().view(&id(A)).await.unwrap();
        assert_eq!((v.check.state, v.check.last.is_some()), (CheckState::Waiting, true));
        let peer = v.tunnel.peer().clone();
        let e = if endpoint {
            let endpoint = "192.0.2.9:51820".into();
            let (public_key, allowed_ips) = (peer.public_key, peer.allowed_ips);
            let e = record::PeerEdit { public_key, preshared_key: None, endpoint, allowed_ips, persistent_keepalive: peer.persistent_keepalive };
            TunnelEdit { peer: Some(e), ..TunnelEdit::default() }
        } else {
            period(60)
        };
        x.owned(A, move |d, id| record::edit(d, id, e, None)).await;
        let c = x.t().view(&id(A)).await.unwrap().check;
        let want = if endpoint { 50 } else { 60 };
        assert_eq!((c.settings.interval_sec, c.state, c.last), (want, CheckState::Paused, None));
    }
}

// B17: модуль, получивший `failed`, застаёт сделанное ядром и новое состояние: сначала команды, потом
// `tunnel.changed`, потом `tunnel.check`. Мутация: событие до лечения → красный.
#[tokio::test(start_paused = true)]
async fn failed_event_after_repair() {
    let (x, p) = sx_probed_on(Backend::Kernel, Some("amneziawg")).await;
    p.answer(Duration::from_secs(1), Some(awgm_proto::check::CheckCause::NoLink));
    // Висящая проба — по прежнему ответу; новая — с правкой периода.
    let e = TunnelEdit { check: Some(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() }), ..TunnelEdit::default() };
    x.t().edit(&id(A), e).await.unwrap();
    let mut tap = x.w.bus.tap();
    let (w, before) = (x.w.clone(), Arc::new(std::sync::Mutex::new(None)));
    let mut early = x.w.bus.tap();
    let seen = before.clone();
    x.rec.rule(
        "listen-port 0",
        Run::Call(Box::new(move || {
            let state = w.checks.view(&id(A)).unwrap().1.state;
            let sent = drained(&mut early).iter().any(|e| matches!(e, BusEvent::Core(CoreEvent::TunnelCheck { .. })));
            *seen.lock().unwrap() = Some((state, sent));
        })),
    );
    let (mut changed, t0) = (false, Instant::now());
    loop {
        assert!(t0.elapsed() < Duration::from_secs(600), "`tunnel.check` нет");
        match next(&mut tap).await {
            BusEvent::Core(CoreEvent::TunnelChanged { .. }) => changed = x.w.checks.view(&id(A)).unwrap().1.state == CheckState::Down,
            BusEvent::Core(CoreEvent::TunnelCheck { id: i, state, .. }) => {
                assert_eq!((i, state), (id(A).into(), awgm_proto::check::CheckEvent::Failed));
                break;
            }
            _ => {}
        }
    }
    assert!(changed, "`tunnel.changed` с новым состоянием — раньше");
    assert_eq!(*before.lock().unwrap(), Some((CheckState::Waiting, false)));
}
