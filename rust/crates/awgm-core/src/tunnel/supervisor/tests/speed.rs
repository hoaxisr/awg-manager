//! Замер скорости не переживает остановку своего туннеля и ядра.

use super::*;
use crate::tunnel::speed::kit::{Viewer, measuring};
use awgm_devkit::assert_reaped;

/// Поднятый туннель `A` и его идущий замер. Часы дальше — настоящие: на стоячих наступил бы срок замера.
async fn sx_measured(be: Backend, dev: Option<&str>) -> (Sx, u32, Viewer) {
    let mut x = sx().await;
    x.add(A, be, 2, "running", dev, |_| {}).await;
    x.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
    x.go();
    tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
    x.sync().await;
    tokio::time::resume();
    let (pid, v) = measuring(&x.w, &x.d, A).await;
    (x, pid, v)
}

async fn ended_by_tunnel(pid: u32, v: &mut Viewer) {
    let e = v.next().await;
    assert_eq!((&e["id"], &e["error"]), (&json!(A), &json!("Туннель остановлен во время замера")), "{e}");
    assert_reaped(pid);
}

// Мутация: без `halt` в `sync_check` → красный.
#[tokio::test(start_paused = true)]
async fn interface_down_ends_measurement() {
    let (x, pid, mut v) = sx_measured(Backend::NativeWg, None).await;
    // Правка, не роняющая туннель, замер не трогает.
    x.t().check_now(Some(&id(A))).unwrap();
    x.sync().await;
    assert_eq!(v.rest(), Vec::<Value>::new());
    x.hook(layer("Wireguard2", "nwg2", "conf", "disabled")).await;
    ended_by_tunnel(pid, &mut v).await;
}

// Мутация: без `halt` в `Event::Delete` → красный.
#[tokio::test(start_paused = true)]
async fn delete_ends_measurement() {
    let (x, pid, mut v) = sx_measured(Backend::NativeWg, None).await;
    x.t().delete(&id(A)).await.unwrap();
    ended_by_tunnel(pid, &mut v).await;
}

// К концу перезапуска хуки уже показали туннель поднятым, а устройство — другое. Мутация: без `halt` в `Task::stop` → красный.
#[tokio::test(start_paused = true)]
async fn restart_ends_measurement() {
    let (x, pid, mut v) = sx_measured(Backend::Kernel, Some("amneziawg")).await;
    let w = x.w.clone();
    x.rec.rule("link set up", Run::Call(Box::new(move || w.ndms.ifaces().apply(layer("OpkgTun2", "opkgtun2", "conf", "running")))));
    x.t().edit(&id(A), mtu_edit(&x.rec_of(A).unwrap())).await.unwrap();
    ended_by_tunnel(pid, &mut v).await;
}

// Чужой замер остановка туннеля не трогает. Мутация: `halt` без сверки id → красный.
#[tokio::test(start_paused = true)]
async fn other_tunnel_does_not_end_measurement() {
    let (x, pid, mut v) = sx_measured(Backend::NativeWg, None).await;
    x.w.speed.halt(&id(B));
    x.w.speed.cancel().await;
    assert_eq!(v.next().await["cancelled"], true);
    assert_reaped(pid);
}

// Мутация: без `cancel` в `shutdown` → красный.
#[tokio::test(start_paused = true)]
async fn core_stop_ends_measurement() {
    let (mut x, pid, _v) = sx_measured(Backend::NativeWg, None).await;
    x.t.take().unwrap().shutdown().await;
    assert_reaped(pid);
}
