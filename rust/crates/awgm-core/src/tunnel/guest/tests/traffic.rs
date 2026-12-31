//! Туннели модулей в опросе трафика.

use axum::extract::State;

use super::*;
use crate::tunnel::traffic::{self, Traffic, get_view};

async fn series(t: &Traffic) -> Value {
    let r = get_view(State(t.clone()), "/api/traffic?period=3m".parse().unwrap()).await.ok().unwrap();
    serde_json::from_slice::<Value>(&axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap()).unwrap()["tunnels"].take()
}

// Мутации: опрос без туннелей модулей; пропавший из списка остаётся.
#[tokio::test]
async fn guest_traffic_is_collected_under_its_id() {
    let x = gx().await;
    x.ready().await;
    x.iface("OpkgTun7", "Дом [awgm:x-foo/de-1]", 0);
    x.lists(json!([one("de-1", "Германия", "running", json!("OpkgTun7"))]));
    x.read().await;
    tokio::time::pause();
    let from = tokio::time::Instant::now();
    let t = traffic::spawn(x.w.clone(), x.g.clone(), move || 1_800_000_000 + from.elapsed().as_secs());
    tokio::time::sleep(Duration::from_secs(1)).await;
    set_counters(&x.w.sysfs, "opkgtun7", 6000, 80);
    tokio::time::sleep(Duration::from_secs(60)).await;
    let v = series(&t).await;
    assert_eq!(x.g.counters().await[0].1.as_deref(), Some("opkgtun7"), "по устройству узнают, через кого идёт прокси");
    let sum: u64 = v["x-foo:de-1"]["rx"].as_array().unwrap().iter().map(|n| n.as_u64().unwrap()).sum();
    assert_eq!((sum, &v["x-foo:de-1"]["txTotal"]), (6000, &json!(80)));
    // Чтение по сокету — на идущих часах: остановленные перескочили бы на его срок.
    tokio::time::resume();
    x.lists(json!([]));
    x.read().await;
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(series(&t).await, json!({}));
}
