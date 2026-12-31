//! «Скачивать через» у проверки новой версии и сама настройка. У установщика — `module/install/tests/via.rs`.

use awgm_devkit::fetch::FakeReply;
use serde_json::json;

use super::*;
use crate::data::CoreData;
use crate::testutil::{FakeNdms, TmpDir, tunnels_on};
use crate::tunnel::record;
use crate::tunnel::world::{World, test_up};
use crate::update::rig::{Rig, index_of, rig};

pub(crate) const UP: &str = "t-aaaaaa";
/// Устройство туннеля `UP`.
pub(crate) const DEV: &str = "nwg2";

/// Работающий туннель `UP` с именем `tun`; задачи у него нет — состояние только наблюдаемое.
pub(crate) async fn up(w: &World, f: &FakeNdms) {
    link(w, f, "up");
    test_up(w, f, UP).await;
}

/// Связь туннеля `UP`; его интерфейс остаётся поднятым.
pub(crate) fn link(w: &World, f: &FakeNdms, state: &str) {
    f.set_iface("Wireguard2", json!({ "link": state }));
    w.ndms.ifaces().mark_dirty();
}

pub(crate) async fn delete(w: &World) {
    w.store.update(|d| record::remove(d, &UP.parse().unwrap())).await.unwrap();
}

fn id() -> Option<TunnelId> {
    Some(UP.parse().unwrap())
}

// Q6: работает — это «Работает» в списке туннелей, а не поднятый интерфейс. Мутации: `Down` → `Ok(None)`; судить по
// `is_up`; удаление меняет настройку; незнакомый записан → красный.
#[tokio::test]
async fn q6_interface_follows_the_tunnel() {
    let (d, f) = (TmpDir::new("via"), FakeNdms::start("{}").await);
    let (w, _hooks, t) = tunnels_on(&f, &d, None).await;
    let via = Via(t);
    let now = async || via.interface(via.setting().as_ref()).await;
    assert_eq!(now().await, Ok(None));
    let e = via.set(id()).await.unwrap_err();
    assert!(e.message().contains("settings.updates.via"), "{}", e.message());
    assert_eq!((via.setting(), d.join("core.json").exists()), (None, false));
    up(&w, &f).await;
    assert!(via.set(id()).await.unwrap() && !via.set(id()).await.unwrap());
    let disk: CoreData = serde_json::from_slice(&std::fs::read(d.join("core.json")).unwrap()).unwrap();
    assert_eq!(disk.settings.updates.via, id());
    assert_eq!(now().await, Ok(Some(DEV.to_owned())));
    link(&w, &f, "down");
    assert!(via.0.is_up(&UP.parse().unwrap()).await);
    assert_eq!(now().await, Err(ViaError::Down { name: "tun".to_owned() }));
    delete(&w).await;
    assert_eq!((now().await, via.setting()), (Err(ViaError::Gone), id()));
    assert!(via.set(None).await.unwrap());
    assert_eq!(now().await, Ok(None));
}

/// Первая проверка — напрямую — прошла; туннель `UP` работает.
async fn direct(reply: fn(&serde_json::Value) -> FakeReply) -> Rig {
    let mut r = rig(Some("http://h/x"), reply).await;
    r.told("checked").await;
    up(&r.w, &r.f).await;
    r
}

// Q6: индекс идёт через туннель, имя узла разрешает система. Мутации: проверка без интерфейса; смена `via` — не
// повод; тот же `via` — повод → красный.
#[tokio::test]
async fn q6_check_goes_through_the_tunnel() {
    let mut r = direct(|_| index_of("999.0.0")).await;
    r.updates.edit(None, id()).await.unwrap();
    assert_eq!(r.told("checking").await, ["settings changed", "update settings", "update checking"]);
    // О версии в том же индексе прежний итог ещё говорит.
    assert_eq!(r.json().await["latest"]["version"], "999.0.0");
    r.told("checked").await;
    r.updates.edit(None, id()).await.unwrap();
    r.quiet(2).await;
    r.updates.edit(None, None).await.unwrap();
    r.told("checked").await;
    let sent: Vec<_> = r.server.calls().iter().map(|c| (c.get("interface").cloned(), c.get("dns").cloned())).collect();
    assert_eq!(sent, [(None, None), (Some(json!(DEV)), None), (None, None)]);
    r.updates.shutdown().await;
}

// Q6: туннель лежит — отказ с его именем, загрузчик не запускался; туннель поднялся — проверку не начинает и он.
// Мутации: уйти на прямой путь; `viaDown` — из итога проверки → красный.
#[tokio::test]
async fn q6_check_refuses_when_the_tunnel_is_down() {
    let mut r = direct(|_| index_of("999.0.0")).await;
    link(&r.w, &r.f, "down");
    r.updates.edit(None, id()).await.unwrap();
    r.told("checked").await;
    let (v, why) = (r.json().await, "туннель «tun» не работает");
    assert_eq!((&v["via"], &v["viaDown"], &v["checkError"], v.get("latest")), (&json!(UP), &json!(why), &json!({"code": "download_failed", "message": why}), None));
    assert_eq!(r.server.calls().len(), 1);
    link(&r.w, &r.f, "up");
    r.quiet(1).await;
    let v = r.json().await;
    assert_eq!((v.get("viaDown"), &v["checkError"]["message"]), (None, &json!(why)));
    r.updates.shutdown().await;
}

// Отказ прежнего пути после смены туннеля не показан. Мутация: отказ не сверять с `via` → красный.
#[tokio::test]
async fn q6_change_drops_the_old_refusal() {
    let mut r = direct(|_| FakeReply::refused(10, "h: таймаут")).await;
    assert_eq!(r.json().await["checkError"]["message"], "h: таймаут");
    r.updates.edit(None, id()).await.unwrap();
    r.told("checking").await;
    let v = r.json().await;
    assert_eq!((v.get("checkError"), v.get("checkedAt")), (None, None));
    r.told("checked").await;
    assert_eq!(r.json().await["checkError"]["message"], "h: таймаут");
    r.updates.shutdown().await;
}
