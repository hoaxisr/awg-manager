//! Удержания в политиках (`owned.holds`) и настройка `check.hold` в core.json.

use super::*;

fn read(d: &CoreData) -> CoreData {
    serde_json::from_slice(&json(d)).unwrap()
}

fn held() -> (CoreData, TunnelId) {
    let (mut d, i) = (with(&["t-aaaaaa"]), id("t-aaaaaa"));
    set_link(&mut d, &i, Some(link())).unwrap();
    set_holds(&mut d, &i, vec![PolicyHold { policy: "Policy0".into(), name: "Гости".into(), order: 1 }]).unwrap();
    (d, i)
}

// Запись с изменённой проверкой, но без `hold` и удержаний, читается и пишется теми же байтами. Мутация: писать
// выключенный `hold` или пустой `holds` → красный.
#[test]
fn record_without_hold_keeps_its_bytes() {
    let mut d = CoreData::default();
    let c = CheckEdit { interval_sec: Some(60), ..CheckEdit::default() };
    create(&mut d, id("t-aaaaaa"), TunnelCreate { check: Some(c), ..new("x") }, None, 1).unwrap();
    let bytes = json(&d);
    assert!(!String::from_utf8_lossy(&bytes).contains(r#""hold"#));
    assert_eq!(json(&read(&d)), bytes);
}

// Мутация: `#[serde(skip)]` у `holds` → красный.
#[test]
fn holds_survive_core_json() {
    let (d, i) = held();
    assert_eq!(read(&d).tunnels.get(&i).unwrap().holds(), d.tunnels.get(&i).unwrap().holds());
    assert_eq!(d.tunnels.get(&i).unwrap().holds().len(), 1);
}

// Разрешение живо, пока жив интерфейс. Мутации: не стирать; стирать при любом `set_link` → красный.
#[test]
fn link_change_drops_holds() {
    let other = Link::from_system(Backend::Kernel, "OpkgTun4".into(), "opkgtun4".into());
    for (next, left) in [(Some(link()), 1), (Some(other), 0), (None, 0)] {
        let (mut d, i) = held();
        set_link(&mut d, &i, next.clone()).unwrap();
        assert_eq!(d.tunnels.get(&i).unwrap().holds().len(), left, "{next:?}");
    }
}
