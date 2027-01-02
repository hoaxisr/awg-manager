use super::*;
use crate::fixtures::{TCP, known};
use crate::proc::line;
use awgm_devkit::TmpDir;
use awgm_proto::testkit::FakeCore;
use serde_json::json;

async fn fake(name: &str) -> (TmpDir, FakeCore, Core) {
    let d = TmpDir::new(name);
    let fake = FakeCore::start(&d.join("c.sock")).await;
    known(&fake);
    let core = Core::new(d.join("c.sock"), "connections".parse().unwrap());
    (d, fake, core)
}

// Мутации: имя клиента без имени в ответе; метка группы без маски; группа с меткой 0 — в таблице → красный.
#[tokio::test]
async fn every_source_answers() {
    let (_d, _fake, core) = fake("src").await;
    let s = read(&core).await;
    assert_eq!(s.missing, Vec::<&str>::new());
    assert_eq!((s.tunnels.len(), s.ifaces.len(), s.devices.len()), (2, 5, 1));
    assert_eq!(s.peers, [("10.8.0.3".parse().unwrap(), "Планшет".to_owned())].into());
    assert_eq!(s.groups, [(0x4005_0000, "Зарубежное".to_owned())].into());
    assert_eq!(s.rules.len(), 1);
    assert!(s.flows.of(&line(TCP).unwrap()).is_some());
    // Соединение несёт и чужие биты: группу называют только биты FIRC.
    assert_eq!(s.groups.get(&groups::part(1_074_069_644)).map(String::as_str), Some("Зарубежное"));
    assert_eq!(s.groups.get(&groups::part(268_434_092)), None);
}

// Мутации: отказ источника — отказ всего; отказ не назван; нет компонента соседа — он в `missing`; остановлен —
// не сказано; ответ роутера — в журнале; сосед остановлен — строка журнала → красный.
#[tokio::test]
async fn refusal_of_each_source_is_named() {
    let (_d, fake, core) = fake("refuse").await;
    for (path, status, missing, logged) in [
        ("/tunnels", 500, &["routes"][..], true),
        ("/ndms/interfaces", 504, &["routes"], true),
        ("/ndms/rci/show/ip/hotspot", 504, &["clients"], true),
        ("/ndms/rci/show/object-group/fqdn", 502, &["rules"], true),
        ("/shared/firc.groups", 404, &[], false),
        ("/shared/firc.groups", 503, &["groups"], false),
        ("/shared/firc.groups", 502, &["groups"], true),
        ("/shared/awgserver.clients", 404, &[], false),
        ("/shared/awgserver.clients", 503, &["peers"], false),
        ("/shared/awgserver.clients", 500, &["peers"], true),
        ("/shared/shoes.connections", 404, &[], false),
        ("/shared/shoes.connections", 503, &["sites"], false),
        ("/shared/shoes.connections", 502, &["sites"], true),
    ] {
        known(&fake);
        fake.rule("GET", path, status, json!({"code": "x", "message": "отказ"}));
        awgm_proto::log::take_lines();
        assert_eq!(read(&core).await.missing, missing, "{path} {status}");
        assert_eq!(!awgm_proto::log::take_lines().is_empty(), logged, "{path} {status}");
    }
    // Ответ не той формы — тоже отказ источника.
    known(&fake);
    fake.rule("GET", "/ndms/rci/", 200, json!("не список"));
    awgm_proto::log::take_lines();
    assert_eq!(read(&core).await.missing, ["clients", "rules"]);
    let lines = awgm_proto::log::take_lines();
    assert!(lines.len() == 2 && lines.iter().all(|l| !l.contains("не список")), "{lines:?}");
}

// Мутация: другой срок → красный.
#[tokio::test(start_paused = true)]
async fn silent_source_is_not_waited_for() {
    let from = tokio::time::Instant::now();
    assert_eq!(bounded::<(), String>("молчун", std::future::pending()).await, None);
    assert_eq!(from.elapsed(), BOUND);
}
