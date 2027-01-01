use super::*;
use std::io;
use std::net::SocketAddr;
use std::sync::Mutex;

use awgm_devkit::rig::{Rig, Running};
use awgm_devkit::within;
use awgm_proto::core::Core;
use awgm_proto::events::CoreEvent;
use awgm_proto::log::take_lines;
use serde_json::{Value, json};

use crate::fixtures::{ICMP, TCP, UDP, known, router as system};
use crate::keeper::System;
use crate::run;

const SNAPSHOT: &str = "/api/m/connections/snapshot";

async fn started(h: &Rig, system: System) -> Running {
    h.started(|get, stop| run(get, stop, system)).await
}

async fn rig(name: &str) -> Rig {
    let h = Rig::new(name, "connections").await;
    known(&h.fake);
    h
}

/// Новый снимок; возврат — его путь и сводка.
async fn take(h: &Rig) -> (String, Value) {
    let (status, sum) = h.call("POST", SNAPSHOT, "").await;
    assert_eq!(status, 200, "{sum}");
    (format!("{SNAPSHOT}/{}", sum["id"].as_str().unwrap()), sum)
}

async fn rows(h: &Rig, snap: &str) -> (u16, Value) {
    h.call("GET", &format!("{snap}/rows"), "").await
}

/// Запросы к ядру, кроме старта.
fn reads(h: &Rig) -> usize {
    h.requests().iter().filter(|r| !["GET /events", "POST /ready"].contains(&r.as_str())).count()
}

// B2–B4. Мутации: чтение при старте; страница, отбор или группы читают заново; старый снимок жив; чужой номер — не
// 404; снятый чужим `DELETE` → красный.
#[tokio::test]
async fn one_snapshot_serves_every_question() {
    let h = rig("one").await;
    let m = started(&h, system(&h.d, &format!("{TCP}\n{UDP}\n"))).await;
    assert_eq!(rows(&h, &format!("{SNAPSHOT}/a")).await.0, 404);
    assert_eq!(reads(&h), 0, "{:?}", h.requests());

    let (first, sum) = take(&h).await;
    assert_eq!((&sum["total"], &sum["missing"]), (&json!(2), &json!([])));
    let sources = reads(&h);
    std::fs::write(h.d.join("conntrack"), ICMP).unwrap();
    let (status, list) = rows(&h, &first).await;
    assert_eq!((status, &list["total"], &list["rows"][0]["client"]["name"]), (200, &json!(2), &json!("Ноутбук")), "{list}");
    let (status, groups) = h.call("GET", &format!("{first}/groups?by=client&proto=tcp"), "").await;
    assert_eq!((status, &groups["total"]), (200, &json!(1)), "{groups}");
    assert_eq!(h.call("GET", &format!("{first}/rows?nope=1"), "").await.1["code"], "invalid_body");
    assert_eq!(reads(&h), sources, "запрос к снимку роутер не трогает");

    let (second, sum) = take(&h).await;
    assert_eq!(sum["total"], 1);
    let (status, gone) = rows(&h, &first).await;
    assert_eq!((status, &gone["code"]), (404, &json!("connections.snapshot_gone")));
    // Опоздавший уход со старого снимка нового не снимает.
    assert_eq!(h.call("DELETE", &first, "").await, (204, Value::Null));
    assert_eq!(rows(&h, &second).await.0, 200);
    for _ in 0..2 {
        assert_eq!(h.call("DELETE", &second, "").await, (204, Value::Null));
    }
    assert_eq!(rows(&h, &second).await.0, 404);
    assert_eq!(m.stop().await, 0);
}

// Мутации: `viewers` не слушается; снимок снимает и появление зрителя → красный.
#[tokio::test]
async fn closed_panel_frees_the_snapshot() {
    let h = rig("viewers").await;
    let _m = started(&h, system(&h.d, TCP)).await;
    let (snap, _) = take(&h).await;
    h.fake.emit(CoreEvent::Viewers { present: true });
    h.fake.emit(CoreEvent::TunnelDeleted { id: "t-aaaaaa".parse().unwrap() });
    for _ in 0..20 {
        assert_eq!(rows(&h, &snap).await.0, 200);
    }
    h.fake.emit(CoreEvent::Viewers { present: false });
    let freed = async { while rows(&h, &snap).await.0 == 200 {} };
    within("снимок снят", freed).await;
}

// Мутации: второй читает сам; второй получает прошлый итог; панель закрыта во время чтения, а снимок остался → красный.
#[tokio::test]
async fn two_at_once_read_once() {
    let h = rig("twice").await;
    let keeper = Keeper::new(Core::new(h.d.join("c.sock"), "connections".parse().unwrap()), system(&h.d, TCP));
    let old = keeper.clone().take().await.unwrap();
    let (a, b) = tokio::join!(keeper.clone().take(), keeper.clone().take());
    let (a, b) = (a.unwrap().id, b.unwrap().id);
    assert!(a == b && a != old.id);
    assert_eq!(h.count("GET /tunnels"), 2);
    assert!(keeper.with(&a, |_| ()).is_ok());

    let k = keeper.clone();
    h.fake.on("GET", "/tunnels", move |_| k.closed());
    let left = keeper.clone().take().await.unwrap();
    assert!(keeper.with(&left.id, |_| ()).is_err());
}

// B9. Мутации: код или статус другой; отказ чтения снимает прежний снимок; отказ источника — отказ снимка → красный.
#[tokio::test]
async fn unreadable_table_is_503_and_keeps_the_old_list() {
    let h = rig("unread").await;
    let _m = started(&h, system(&h.d, TCP)).await;
    let (snap, _) = take(&h).await;
    std::fs::remove_file(h.d.join("conntrack")).unwrap();
    let (status, refusal) = h.call("POST", SNAPSHOT, "").await;
    assert_eq!((status, &refusal["code"]), (503, &json!("connections.conntrack_unavailable")));
    assert_eq!(rows(&h, &snap).await.0, 200);

    std::fs::write(h.d.join("conntrack"), TCP).unwrap();
    std::fs::remove_dir_all(h.d.join("net")).unwrap();
    h.fake.rule("GET", "/ndms/rci/", 504, json!({"code": "ndms_timeout", "message": "долго"}));
    let (snap, sum) = take(&h).await;
    assert_eq!(sum["missing"], json!(["clients", "rules", "routes"]));
    assert_eq!(rows(&h, &snap).await.1["rows"][0]["route"], "if59");
}

type Asked = Arc<Mutex<Vec<(u8, SocketAddr, SocketAddr)>>>;

/// Роутер, который записывает просьбы о разрыве и отвечает `errno`.
fn killing(h: &Rig, errno: Arc<Mutex<Option<i32>>>) -> (System, Asked) {
    let asked = Asked::default();
    let a = asked.clone();
    let kill = Box::new(move |proto, src, dst| {
        a.lock().unwrap().push((proto, src, dst));
        errno.lock().unwrap().map_or(Ok(()), |n| Err(io::Error::from_raw_os_error(n)))
    });
    (System { kill, ..system(&h.d, &format!("{TCP}\n{UDP}\n{ICMP}\n")) }, asked)
}

// B10. Мутации: запись остаётся после успеха; уходит после отказа; icmp уходит роутеру; разные семейства — не 400;
// местами источник и назначение; снимок перечитан → красный.
#[tokio::test]
async fn kill_removes_the_record_only_when_it_worked() {
    let h = rig("kill").await;
    let errno = Arc::new(Mutex::new(Some(1)));
    let (system, asked) = killing(&h, errno.clone());
    let _m = started(&h, system).await;
    let (snap, _) = take(&h).await;
    let sources = reads(&h);
    let body = |proto: &str, dst: &str| json!({"proto": proto, "src": "192.168.1.15", "srcPort": 49158, "dst": dst, "dstPort": 443}).to_string();
    let tcp = body("tcp", "203.0.113.133");

    take_lines();
    let (status, refusal) = h.call("POST", KILL_PATH, &tcp).await;
    assert_eq!((status, &refusal["code"], &refusal["details"]), (500, &json!("connections.kill_failed"), &json!({"errno": 1})));
    assert!(refusal["message"].as_str().unwrap().contains("os error 1"), "{refusal}");
    let lines = take_lines();
    assert!(lines.len() == 1 && !lines[0].contains("192.168") && !lines[0].contains("203.0"), "{lines:?}");
    assert_eq!(rows(&h, &snap).await.1["total"], 3);
    let want = (6, "192.168.1.15:49158".parse().unwrap(), "203.0.113.133:443".parse().unwrap());
    assert_eq!(std::mem::take(&mut *asked.lock().unwrap()), [want]);

    for (bad, status, code) in [
        (body("icmp", "203.0.113.133"), 409, "connections.not_killable"),
        (body("tcp", "2001:db8::1"), 400, "invalid_body"),
        (body("tcp", "дом"), 400, "invalid_body"),
        (tcp.replace("srcPort", "port"), 400, "invalid_body"),
    ] {
        let (got, refusal) = h.call("POST", KILL_PATH, &bad).await;
        assert_eq!((got, refusal["code"].as_str()), (status, Some(code)), "{bad}");
    }
    assert!(asked.lock().unwrap().is_empty());

    *errno.lock().unwrap() = None;
    assert_eq!(h.call("POST", KILL_PATH, &tcp).await, (204, Value::Null));
    let left = rows(&h, &snap).await.1;
    assert_eq!(left["total"], 2);
    assert!(left["rows"].as_array().unwrap().iter().all(|r| r["proto"] != "tcp"), "{left}");
    assert_eq!(reads(&h), sources);
    // Снимка нет — рвётся и без него.
    h.call("DELETE", &snap, "").await;
    assert_eq!(h.call("POST", KILL_PATH, &tcp).await.0, 204);
}
