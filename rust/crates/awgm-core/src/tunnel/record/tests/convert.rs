//! Перевод записи с kernel на nativewg (B52): что остаётся и почему нельзя.

use super::*;
use crate::ndms::{Firmware, firmware::Release};

const X: &str = "t-aaaaaa";
const Y: &str = "t-bbbbbb";

fn refused(d: &CoreData, r: Option<&Release>) -> String {
    converted(&d.tunnels, &id(X), r).unwrap_err().to_string()
}

fn fits(edit: impl FnOnce(&mut TunnelCreate)) -> CoreData {
    let mut d = with(&[Y]);
    let mut c = new("дом");
    edit(&mut c);
    create(&mut d, id(X), c, None, 7).unwrap();
    d
}

// Мутации: меняется что-то, кроме вида, `default_route` и `owned`; удержания стёрты; прежний `link`, `working` или
// `stale` остались; `adopted_by` потерян → красный. Файл читает и прежний разбор: полей новых нет.
#[test]
fn converted_keeps_everything_but_backend() {
    let mut d = fits(|c| (c.default_route, c.enabled) = (true, true));
    let hold = PolicyHold { policy: "Policy0".into(), name: "Гости".into(), order: 1 };
    set_link(&mut d, &id(X), Some(link())).unwrap();
    set_endpoint_route(&mut d, &id(X), Some(route())).unwrap();
    set_holds(&mut d, &id(X), vec![hold.clone()]).unwrap();
    set_dns(&mut d, &id(X), vec!["1.1.1.1".parse().unwrap()]).unwrap();
    edit(&mut d, &id(X), full_edit(), None).unwrap();
    set_stale(&mut d, &id(X), true).unwrap();
    set_enabled(&mut d, &id(X), true).unwrap();
    adopt(&mut d, &id(X), &"freevpn".parse().unwrap()).unwrap();
    let was = d.tunnels.get(&id(X)).unwrap().clone();
    let t = converted(&d.tunnels, &id(X), Some(&Release::kn1810())).unwrap();
    let want = Tunnel { backend: Backend::NativeWg, default_route: false, owned: Owned { holds: vec![hold], ..Owned::default() }, ..was };
    assert!(t == want, "{t:?}");

    // Запись сменили, пока шёл импорт, — правка ждёт; нет — ждать нечего.
    let l = Link::from_system(Backend::NativeWg, "Wireguard2".into(), "nwg2".into());
    for changed in [false, true] {
        let mut d = d.clone();
        if changed {
            edit(&mut d, &id(X), TunnelEdit { wan: Some(WanRef::Auto), ..Default::default() }, None).unwrap();
        }
        convert(&mut d, &id(X), l.clone(), t.config(), Some(&Release::kn1810())).unwrap();
        let now = d.tunnels.get(&id(X)).unwrap();
        assert_eq!((now.link(), now.restart_pending(), now.stale()), (Some(&l), changed, false));
        let mut owned: Vec<String> = serde_json::to_value(now).unwrap()["owned"].as_object().unwrap().keys().cloned().collect();
        owned.retain(|k| k != "working");
        assert_eq!(owned, ["holds", "link"]);
    }
}

// Мутации: любая из проверок снята / стоит после общей → красный.
#[test]
fn converted_refusals_say_why() {
    let ok = Release::kn1810();
    let old = Release { fw: Firmware { major: 5, minor: 1 }, stage: 'C', build: 1, model: "KN-1810".into() };
    let d = fits(|_| {});
    for r in [Some(&old), None] {
        assert_eq!(refused(&d, r), "nativewg — только на KeeneticOS 5.02.A.11 и новее (ASC 3.x)");
    }
    let d = fits(|c| c.wan = WanRef::Tunnel(id(Y)));
    assert_eq!(refused(&d, Some(&ok)), "туннель идёт через «tun0», а тот работает через модуль ядра: сначала переведите его");
    // Родителя перевели — можно и его, но не с сервером IPv6.
    let parent = |c: &mut TunnelCreate| c.wan = WanRef::Tunnel(id(Y));
    for (v6, want) in [(false, None), (true, Some(V6_VIA_TUNNEL.to_owned()))] {
        let mut d = fits(|c| {
            parent(c);
            if v6 {
                c.peer.endpoint = "[2001:db8::1]:51820".into();
            }
        });
        let y = converted(&d.tunnels, &id(Y), Some(&ok)).unwrap();
        d.tunnels.0.insert(id(Y), y);
        assert_eq!(converted(&d.tunnels, &id(X), Some(&ok)).err().map(|e| e.to_string()), want);
    }
    let mut d = fits(|_| {});
    let t = converted(&d.tunnels, &id(X), Some(&ok)).unwrap();
    d.tunnels.0.insert(id(X), t);
    assert_eq!(refused(&d, Some(&ok)), "туннель уже работает средствами Keenetic");
}
